//! Lexical module resolution (`@` paths and static `let` module bindings)
//! runs before HIR construction. Runtime names are canonical.
use crate::{
    CompileError, Expr, ExprKind, Program, Span, Stmt, TypeExpr, TypeExprKind, ast::ModuleAnchor,
};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

mod budget;
pub(crate) use budget::Budget;

pub(crate) fn declaration(statement: &Stmt) -> Option<(&str, bool)> {
    match statement {
        Stmt::Global { name, .. } => Some((name, true)),
        Stmt::Function { name, exported, .. }
        | Stmt::Struct { name, exported, .. }
        | Stmt::Enum { name, exported, .. }
        | Stmt::TypeAlias { name, exported, .. }
        | Stmt::Property { name, exported, .. } => Some((name, *exported)),
        Stmt::Protocol { name, .. } => Some((name, false)),
        _ => None,
    }
}

#[derive(Clone, Debug)]
enum StaticBinding {
    /// `let m = @ch01.adv01` or `let dir = @root.common`
    Module { canonical: String },
    /// `let .{ alice } = @root.common.char`
    Member {
        canonical: String,
        module_id: usize,
    },
    /// `let t = std.testing` or `let .{ testing } = std`
    BuiltinStdModule { canonical: String },
    /// `let .{ assertEquals } = std.testing`
    BuiltinStdMember { canonical: String },
}

#[derive(Clone, Debug)]
enum ResolvedChain {
    FileModule {
        canonical: String,
        module_id: usize,
    },
    FolderNamespace {
        canonical: String,
    },
    ExportedMember {
        module_id: usize,
        canonical_symbol: String,
        trailing_members: Vec<String>,
    },
    BuiltinStdFolder {
        canonical: String,
    },
    BuiltinStdModule {
        canonical: String,
    },
    BuiltinStdMember {
        canonical: String,
        trailing_members: Vec<String>,
    },
}

pub(crate) struct Scope<'a> {
    current_dir: Option<String>,
    own: BTreeMap<String, String>,
    visible: BTreeSet<Arc<str>>,
    exports: &'a [BTreeSet<Arc<str>>],
    namespaces: &'a BTreeMap<String, usize>,
    folders: &'a BTreeSet<String>,
    native_functions: &'a BTreeSet<String>,
    dependencies: BTreeSet<usize>,
    locals: Vec<BTreeSet<String>>,
    /// Lexical stack of static module/member bindings. `None` shadows an outer
    /// static binding with a runtime local/parameter/var of the same name.
    static_bindings: Vec<BTreeMap<String, Option<StaticBinding>>>,
    errors: Vec<CompileError>,
    budget: &'a Budget,
    exhausted: bool,
}

impl<'a> Scope<'a> {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        program: &Program,
        namespace: Option<&str>,
        exports: &'a [BTreeSet<Arc<str>>],
        names: &'a BTreeMap<String, usize>,
        folders: &'a BTreeSet<String>,
        native_functions: &'a BTreeSet<String>,
        prelude_visible: &'a BTreeSet<Arc<str>>,
        prelude_deps: &'a [usize],
        budget: &'a Budget,
    ) -> Result<Self, Vec<CompileError>> {
        let initial =
            program
                .statements
                .iter()
                .filter_map(declaration)
                .fold(0usize, |cost, (name, _)| {
                    cost.saturating_add(name.len().saturating_mul(2))
                        .saturating_add(namespace.map_or(0, str::len))
                        .saturating_add(2)
                });
        budget
            .bytes(initial, Span { start: 0, end: 0 })
            .map_err(|error| vec![error])?;
        budget
            .work(prelude_visible.len(), Span { start: 0, end: 0 })
            .map_err(|error| vec![error])?;
        let own = program
            .statements
            .iter()
            .filter_map(declaration)
            .map(|(name, _)| {
                (
                    name.to_owned(),
                    namespace.map_or_else(|| name.to_owned(), |ns| format!("{ns}.{name}")),
                )
            })
            .collect::<BTreeMap<_, _>>();
        let current_dir = namespace.map(|ns| {
            ns.rsplit_once('.')
                .map(|(dir, _)| dir.to_owned())
                .unwrap_or_default()
        });
        let dependencies = prelude_deps.iter().copied().collect();
        Ok(Self {
            current_dir,
            own,
            visible: prelude_visible.clone(),
            exports,
            namespaces: names,
            folders,
            native_functions,
            dependencies,
            locals: Vec::new(),
            static_bindings: Vec::new(),
            errors: Vec::new(),
            budget,
            exhausted: false,
        })
    }

    fn charge(&mut self, cost: usize, span: Span) -> bool {
        if self.exhausted {
            return false;
        }
        if let Err(error) = self.budget.work(cost, span) {
            self.errors.push(error);
            self.exhausted = true;
            false
        } else {
            true
        }
    }

    fn charge_bytes(&mut self, cost: usize, span: Span) -> bool {
        if self.exhausted {
            return false;
        }
        if let Err(error) = self.budget.bytes(cost, span) {
            self.errors.push(error);
            self.exhausted = true;
            false
        } else {
            true
        }
    }

    fn error(&mut self, message: String, span: Span) {
        self.errors.push(CompileError {
            message,
            span: Some(span),
        });
    }

    fn local(&self, name: &str) -> bool {
        self.locals.iter().rev().any(|scope| scope.contains(name))
    }

    fn lookup_static(&self, name: &str) -> Option<&StaticBinding> {
        for frame in self.static_bindings.iter().rev() {
            if let Some(entry) = frame.get(name) {
                return entry.as_ref();
            }
        }
        None
    }

    fn bind_runtime(&mut self, name: &str) {
        if !self.charge_bytes(name.len().saturating_add(1), Span { start: 0, end: 0 }) {
            return;
        }
        if let Some(scope) = self.locals.last_mut() {
            scope.insert(name.into());
        }
        if let Some(frame) = self.static_bindings.last_mut() {
            frame.insert(name.into(), None);
        }
    }

    fn bind_static(&mut self, name: &str, binding: StaticBinding) {
        if !self.charge_bytes(name.len().saturating_add(1), Span { start: 0, end: 0 }) {
            return;
        }
        if let Some(frame) = self.static_bindings.last_mut() {
            frame.insert(name.into(), Some(binding));
        }
    }

    fn push_scope(&mut self) {
        self.locals.push(BTreeSet::new());
        self.static_bindings.push(BTreeMap::new());
    }

    fn pop_scope(&mut self) {
        self.locals.pop();
        self.static_bindings.pop();
    }

    /// Resolve a `@` module path or a continuation off a static module binding.
    fn resolve_chain(
        &mut self,
        anchor: Option<ModuleAnchor>,
        base_canonical: Option<&str>,
        segments: &[&str],
        span: Span,
    ) -> Option<ResolvedChain> {
        // Enforce `super` / `root` placement rules.
        if anchor == Some(ModuleAnchor::Super) && segments.first().copied() == Some("super") {
            self.error(
                "`super` may only appear once at the start of a module path; use `@root....` for distant modules"
                    .into(),
                span,
            );
            return None;
        }
        if segments.contains(&"super") {
            self.error(
                "`super` may only appear at the start of a module path".into(),
                span,
            );
            return None;
        }
        if segments.contains(&"root") {
            self.error(
                "`root` may only appear at the start of a module path".into(),
                span,
            );
            return None;
        }

        let prefix: String = if let Some(base) = base_canonical {
            base.to_owned()
        } else {
            match anchor {
                Some(ModuleAnchor::Root) => String::new(),
                Some(ModuleAnchor::Local) => self.current_dir.clone().unwrap_or_default(),
                Some(ModuleAnchor::Super) => match self.current_dir.as_deref() {
                    None | Some("") => {
                        self.error(
                            "`@super` cannot be used in a root-level module".into(),
                            span,
                        );
                        return None;
                    }
                    Some(dir) => dir
                        .rsplit_once('.')
                        .map(|(parent, _)| parent.to_owned())
                        .unwrap_or_default(),
                },
                None => String::new(),
            }
        };

        let mut all_parts: Vec<&str> = Vec::new();
        if !prefix.is_empty() {
            all_parts.extend(prefix.split('.'));
        }
        all_parts.extend(segments.iter().copied());

        if all_parts.is_empty() {
            return Some(ResolvedChain::FolderNamespace {
                canonical: String::new(),
            });
        }

        let full = all_parts.join(".");
        if !self.charge_bytes(full.len().saturating_add(1), span) {
            return None;
        }

        // Exact file module match takes priority over pure folder check
        // (in Rust 2018 coexistence `foo.hks` + `foo/`, `@foo` is both a file
        // module and has child modules under `foo.*`).
        if let Some(&module_id) = self.namespaces.get(&full) {
            return Some(ResolvedChain::FileModule {
                canonical: full,
                module_id,
            });
        }
        if self.folders.contains(&full) {
            return Some(ResolvedChain::FolderNamespace { canonical: full });
        }

        // Walk from longest prefix down to find an owning file module whose
        // exported member matches the next segment.
        for split in (1..all_parts.len()).rev() {
            let candidate_mod = all_parts[..split].join(".");
            if let Some(&module_id) = self.namespaces.get(&candidate_mod) {
                let member = all_parts[split];
                let canonical_symbol = format!("{candidate_mod}.{member}");
                if self.exports[module_id].contains(canonical_symbol.as_str()) {
                    let trailing_members = all_parts[split + 1..]
                        .iter()
                        .map(|s| (*s).to_owned())
                        .collect();
                    return Some(ResolvedChain::ExportedMember {
                        module_id,
                        canonical_symbol,
                        trailing_members,
                    });
                }
                // Check if `candidate_mod.member` is a folder (meaning a missing child inside it)
                if self.folders.contains(&canonical_symbol) {
                    self.error(format!("unknown module `{full}`"), span);
                    return None;
                }
                self.error(
                    format!("module `{candidate_mod}` does not export `{member}`"),
                    span,
                );
                return None;
            }
        }

        // Helpful hint when an unprefixed `@foo` in a subdirectory meant `@root.foo` or `@super.foo`.
        if anchor == Some(ModuleAnchor::Local) && !prefix.is_empty() {
            let relative = segments.join(".");
            let exists_at_root =
                self.namespaces.contains_key(&relative) || self.folders.contains(&relative);
            if exists_at_root {
                self.error(
                    format!(
                        "unknown module `{full}` in current directory `{prefix}`; use `@root.{relative}` or `@super.{relative}`"
                    ),
                    span,
                );
                return None;
            }
        }

        self.error(format!("unknown module `{full}`"), span);
        None
    }

    fn resolve_std_chain(
        &mut self,
        base: &str,
        segments: &[&str],
        span: Span,
    ) -> Option<ResolvedChain> {
        match crate::std_modules::resolve_std_segments(base, segments) {
            Ok(crate::std_modules::ResolvedStdChain::Folder { canonical }) => {
                Some(ResolvedChain::BuiltinStdFolder { canonical })
            }
            Ok(crate::std_modules::ResolvedStdChain::Module { canonical }) => {
                Some(ResolvedChain::BuiltinStdModule { canonical })
            }
            Ok(crate::std_modules::ResolvedStdChain::Member {
                canonical,
                trailing_members,
            }) => Some(ResolvedChain::BuiltinStdMember {
                canonical,
                trailing_members,
            }),
            Err(message) => {
                self.error(message, span);
                None
            }
        }
    }

    fn resolve_module_expr(&mut self, expr: &Expr) -> Option<Option<ResolvedChain>> {
        // Unpack a `Member` chain rooted at either `ExprKind::ModuleRef` or a
        // static `StaticBinding::Module` identifier.
        let mut tail: Vec<&str> = Vec::new();
        let mut cursor = expr;
        loop {
            match &cursor.kind {
                ExprKind::ModuleRef { anchor, name } => {
                    let mut segments: Vec<&str> = Vec::with_capacity(tail.len() + 1);
                    if let Some(first) = name.as_deref() {
                        segments.push(first);
                    }
                    segments.extend(tail.into_iter().rev());
                    return Some(self.resolve_chain(Some(*anchor), None, &segments, expr.span));
                }
                ExprKind::Ident(name) => {
                    if let Some(binding) = self.lookup_static(name).cloned() {
                        match binding {
                            StaticBinding::Module { canonical } => {
                                let segments: Vec<&str> = tail.into_iter().rev().collect();
                                return Some(self.resolve_chain(
                                    None,
                                    Some(&canonical),
                                    &segments,
                                    expr.span,
                                ));
                            }
                            StaticBinding::BuiltinStdModule { canonical } => {
                                let segments: Vec<&str> = tail.into_iter().rev().collect();
                                return Some(self.resolve_std_chain(&canonical, &segments, expr.span));
                            }
                            StaticBinding::Member { .. }
                            | StaticBinding::BuiltinStdMember { .. } => return None,
                        }
                    }
                    if name == crate::std_modules::STD_ROOT
                        && !self.local(name)
                        && !self.own.contains_key(name)
                        && self.lookup_static(name).is_none()
                    {
                        let segments: Vec<&str> = tail.into_iter().rev().collect();
                        return Some(self.resolve_std_chain(
                            crate::std_modules::STD_ROOT,
                            &segments,
                            expr.span,
                        ));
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

    fn resolve_at_type_path(&mut self, path: &str, span: Span) -> Option<String> {
        if let Some(rest) = path.strip_prefix('@') {
            let mut parts = rest.split('.');
            let first = parts.next()?;
            let (anchor, mut segments): (ModuleAnchor, Vec<&str>) = match first {
                "root" => (ModuleAnchor::Root, Vec::new()),
                "super" => (ModuleAnchor::Super, Vec::new()),
                other => (ModuleAnchor::Local, vec![other]),
            };
            segments.extend(parts);
            match self.resolve_chain(Some(anchor), None, &segments, span)? {
                ResolvedChain::ExportedMember {
                    module_id,
                    canonical_symbol,
                    trailing_members,
                } if trailing_members.is_empty() => {
                    self.record_member_use(module_id, &canonical_symbol);
                    return Some(canonical_symbol);
                }
                ResolvedChain::ExportedMember {
                    module_id,
                    canonical_symbol,
                    trailing_members,
                } => {
                    self.record_member_use(module_id, &canonical_symbol);
                    let mut full = canonical_symbol;
                    for member in trailing_members {
                        full.push('.');
                        full.push_str(&member);
                    }
                    return Some(full);
                }
                ResolvedChain::FileModule { canonical, .. }
                | ResolvedChain::FolderNamespace { canonical }
                | ResolvedChain::BuiltinStdFolder { canonical }
                | ResolvedChain::BuiltinStdModule { canonical } => {
                    self.error(
                        format!("`{canonical}` is a module, not a type"),
                        span,
                    );
                    return None;
                }
                ResolvedChain::BuiltinStdMember {
                    canonical,
                    trailing_members,
                } => {
                    let mut full = canonical;
                    for member in trailing_members {
                        full.push('.');
                        full.push_str(&member);
                    }
                    return Some(full);
                }
            }
        }
        let mut parts = path.split('.');
        let root = parts.next()?;
        if let Some(binding) = self.lookup_static(root).cloned() {
            let rest: Vec<&str> = parts.collect();
            match binding {
                StaticBinding::Module { canonical, .. } => {
                    match self.resolve_chain(None, Some(&canonical), &rest, span)? {
                        ResolvedChain::ExportedMember {
                            module_id,
                            canonical_symbol,
                            trailing_members,
                        } => {
                            self.record_member_use(module_id, &canonical_symbol);
                            let mut full = canonical_symbol;
                            for member in trailing_members {
                                full.push('.');
                                full.push_str(&member);
                            }
                            return Some(full);
                        }
                        ResolvedChain::FileModule { canonical, .. }
                        | ResolvedChain::FolderNamespace { canonical }
                        | ResolvedChain::BuiltinStdFolder { canonical }
                        | ResolvedChain::BuiltinStdModule { canonical } => {
                            self.error(
                                format!("`{canonical}` is a module, not a type"),
                                span,
                            );
                            return None;
                        }
                        ResolvedChain::BuiltinStdMember {
                            canonical,
                            trailing_members,
                        } => {
                            let mut full = canonical;
                            for member in trailing_members {
                                full.push('.');
                                full.push_str(&member);
                            }
                            return Some(full);
                        }
                    }
                }
                StaticBinding::BuiltinStdModule { canonical } => {
                    match self.resolve_std_chain(&canonical, &rest, span)? {
                        ResolvedChain::BuiltinStdMember {
                            canonical,
                            trailing_members,
                        } => {
                            let mut full = canonical;
                            for member in trailing_members {
                                full.push('.');
                                full.push_str(&member);
                            }
                            return Some(full);
                        }
                        ResolvedChain::BuiltinStdFolder { canonical }
                        | ResolvedChain::BuiltinStdModule { canonical }
                        | ResolvedChain::FileModule { canonical, .. }
                        | ResolvedChain::FolderNamespace { canonical } => {
                            self.error(
                                format!("`{canonical}` is a module, not a type"),
                                span,
                            );
                            return None;
                        }
                        ResolvedChain::ExportedMember {
                            canonical_symbol, ..
                        } => return Some(canonical_symbol),
                    }
                }
                StaticBinding::BuiltinStdMember { canonical } => {
                    let mut full = canonical;
                    for member in rest {
                        full.push('.');
                        full.push_str(member);
                    }
                    return Some(full);
                }
                StaticBinding::Member {
                    canonical,
                    module_id,
                } => {
                    self.record_member_use(module_id, &canonical);
                    let mut full = canonical;
                    for member in rest {
                        full.push('.');
                        full.push_str(member);
                    }
                    return Some(full);
                }
            }
        }
        None
    }

    fn record_member_use(&mut self, module_id: usize, canonical_symbol: &str) {
        self.dependencies.insert(module_id);
        if let Some(arc) = self.exports[module_id].get(canonical_symbol) {
            self.visible.insert(Arc::clone(arc));
        } else {
            self.visible.insert(Arc::from(canonical_symbol));
        }
    }

    fn resolve<'n>(&mut self, name: &'n str, span: Span) -> Cow<'n, str> {
        if !self.charge_bytes(name.len().saturating_add(1), span) {
            return Cow::Borrowed(name);
        }
        let root = name.split('.').next().unwrap_or(name);
        if self.local(root) {
            return Cow::Borrowed(name);
        }
        if let Some(binding) = self.lookup_static(name).cloned() {
            match binding {
                StaticBinding::Member {
                    canonical,
                    module_id,
                } => {
                    self.record_member_use(module_id, &canonical);
                    return Cow::Owned(canonical);
                }
                StaticBinding::BuiltinStdMember { canonical } => {
                    return Cow::Owned(canonical);
                }
                StaticBinding::Module { .. } | StaticBinding::BuiltinStdModule { .. } => {}
            }
        }
        if crate::std_modules::is_std_export(name) {
            return Cow::Borrowed(name);
        }
        if let Some(own) = self.own.get(name) {
            if own == name {
                return Cow::Borrowed(name);
            }
            if let Err(error) = self.budget.bytes(own.len(), span) {
                self.errors.push(error);
                self.exhausted = true;
                return Cow::Borrowed(name);
            }
            return Cow::Owned(own.clone());
        }
        if self.visible.contains(name)
            || self.native_functions.contains(name)
            || name.match_indices('.').any(|(dot, _)| {
                self.own
                    .get(&name[dot + 1..])
                    .is_some_and(|own| own == name)
            })
        {
            return Cow::Borrowed(name);
        }
        if name
            .match_indices('.')
            .any(|(dot, _)| self.namespaces.contains_key(&name[..dot]))
        {
            self.error(
                format!(
                    "`{name}` is not visible; reference modules with `@...` or bind with `let m = @...`"
                ),
                span,
            );
        }
        Cow::Borrowed(name)
    }

    fn rename(&mut self, name: &mut String, span: Span) {
        if let Cow::Owned(resolved) = self.resolve(name, span) {
            *name = resolved;
        }
    }

    fn canonical_expression(&self, resolved: String, span: Span) -> Expr {
        // Native selectors retain member syntax; script declarations use a
        // canonical identifier even when their spelling contains dots.
        if self.native_functions.contains(&resolved)
            && !self.visible.contains(resolved.as_str())
            && !self.own.values().any(|own| own == &resolved)
        {
            let mut parts = resolved.split('.');
            let mut value = Expr {
                kind: ExprKind::Ident(parts.next().unwrap_or_default().into()),
                span,
            };
            for member in parts {
                value = Expr {
                    kind: ExprKind::Member {
                        object: Box::new(value),
                        name: member.into(),
                    },
                    span,
                };
            }
            value
        } else {
            Expr {
                kind: ExprKind::Ident(resolved),
                span,
            }
        }
    }

    /// Try to handle `let name = @mod` or `let .{ a, b } = @mod` as a static
    /// compile-time binding. Returns `true` if the statement was consumed as a
    /// static binding (and should be stripped from runtime statements).
    fn try_bind_static_statement(&mut self, statement: &Stmt) -> bool {
        match statement {
            Stmt::Let {
                mutable: false,
                name,
                type_annotation: None,
                value,
                ..
            } => {
                let Some(resolved) = self.resolve_module_expr(value) else {
                    return false;
                };
                match resolved {
                    Some(ResolvedChain::FileModule { canonical, .. }) => {
                        self.bind_static(name, StaticBinding::Module { canonical });
                        true
                    }
                    Some(ResolvedChain::FolderNamespace { canonical }) => {
                        self.bind_static(name, StaticBinding::Module { canonical });
                        true
                    }
                    Some(ResolvedChain::BuiltinStdFolder { canonical })
                    | Some(ResolvedChain::BuiltinStdModule { canonical }) => {
                        self.bind_static(name, StaticBinding::BuiltinStdModule { canonical });
                        true
                    }
                    // `let x = @mod.exported_value` or `let f = std.testing.assertEquals` is a regular runtime binding.
                    Some(ResolvedChain::ExportedMember { .. })
                    | Some(ResolvedChain::BuiltinStdMember { .. }) => false,
                    // Resolution already emitted an error; consume to avoid duplicate error.
                    None => true,
                }
            }
            Stmt::LetDestructure { names, value, span } => {
                let Some(resolved) = self.resolve_module_expr(value) else {
                    self.error(
                        "destructuring `let .{ ... } = ...` requires a static module reference"
                            .into(),
                        *span,
                    );
                    return true;
                };
                let Some(resolved) = resolved else {
                    return true;
                };
                match resolved {
                    ResolvedChain::FileModule {
                        canonical,
                        module_id,
                    } => {
                        for (member_name, member_span) in names {
                            let canonical_member = format!("{canonical}.{member_name}");
                            if self.exports[module_id].contains(canonical_member.as_str()) {
                                self.record_member_use(module_id, &canonical_member);
                                self.bind_static(
                                    member_name,
                                    StaticBinding::Member {
                                        canonical: canonical_member,
                                        module_id,
                                    },
                                );
                            } else if self.namespaces.contains_key(&canonical_member) {
                                self.bind_static(
                                    member_name,
                                    StaticBinding::Module {
                                        canonical: canonical_member,
                                    },
                                );
                            } else if self.folders.contains(&canonical_member) {
                                self.bind_static(
                                    member_name,
                                    StaticBinding::Module {
                                        canonical: canonical_member,
                                    },
                                );
                            } else {
                                self.error(
                                    format!(
                                        "module `{canonical}` does not export `{member_name}`"
                                    ),
                                    *member_span,
                                );
                            }
                        }
                    }
                    ResolvedChain::FolderNamespace { canonical } => {
                        for (child_name, child_span) in names {
                            let child_canonical = if canonical.is_empty() {
                                child_name.clone()
                            } else {
                                format!("{canonical}.{child_name}")
                            };
                            if self.namespaces.contains_key(&child_canonical) {
                                self.bind_static(
                                    child_name,
                                    StaticBinding::Module {
                                        canonical: child_canonical,
                                    },
                                );
                            } else if self.folders.contains(&child_canonical) {
                                self.bind_static(
                                    child_name,
                                    StaticBinding::Module {
                                        canonical: child_canonical,
                                    },
                                );
                            } else {
                                self.error(
                                    format!(
                                        "folder `{canonical}` has no submodule `{child_name}`"
                                    ),
                                    *child_span,
                                );
                            }
                        }
                    }
                    ResolvedChain::BuiltinStdModule { canonical } => {
                        let exports =
                            crate::std_modules::std_module_exports(&canonical).unwrap_or(&[]);
                        for (member_name, member_span) in names {
                            if exports.contains(&member_name.as_str()) {
                                self.bind_static(
                                    member_name,
                                    StaticBinding::BuiltinStdMember {
                                        canonical: format!("{canonical}.{member_name}"),
                                    },
                                );
                            } else {
                                self.error(
                                    format!(
                                        "module `{canonical}` does not export `{member_name}`"
                                    ),
                                    *member_span,
                                );
                            }
                        }
                    }
                    ResolvedChain::BuiltinStdFolder { canonical } => {
                        let children =
                            crate::std_modules::std_folder_children(&canonical).unwrap_or(&[]);
                        for (child_name, child_span) in names {
                            if children.contains(&child_name.as_str()) {
                                self.bind_static(
                                    child_name,
                                    StaticBinding::BuiltinStdModule {
                                        canonical: format!("{canonical}.{child_name}"),
                                    },
                                );
                            } else {
                                self.error(
                                    format!(
                                        "standard library namespace `{canonical}` has no module `{child_name}`"
                                    ),
                                    *child_span,
                                );
                            }
                        }
                    }
                    ResolvedChain::ExportedMember {
                        canonical_symbol, ..
                    }
                    | ResolvedChain::BuiltinStdMember {
                        canonical: canonical_symbol,
                        ..
                    } => {
                        self.error(
                            format!(
                                "`{canonical_symbol}` is a member, not a module; cannot destructure with `let .{{ ... }}`"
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

    pub(crate) fn normalize(
        mut self,
        program: &mut Program,
    ) -> Result<(BTreeSet<Arc<str>>, Vec<usize>), Vec<CompileError>> {
        self.push_scope();
        // Pre-pass: collect top-level static module bindings (`let m = @...` and
        // `let .{ ... } = @...`) so functions declared anywhere in the file can
        // reference them with zero runtime cost.
        let mut consumed = vec![false; program.statements.len()];
        for (index, statement) in program.statements.iter().enumerate() {
            if self.try_bind_static_statement(statement) {
                consumed[index] = true;
            }
        }
        let mut idx = 0usize;
        program.statements.retain(|_| {
            let keep = !consumed[idx];
            idx += 1;
            keep
        });
        for statement in &mut program.statements {
            self.statement(statement, true);
        }
        if self.errors.is_empty() {
            Ok((self.visible, self.dependencies.into_iter().collect()))
        } else {
            Err(self.errors)
        }
    }

    fn block(&mut self, block: &mut crate::Block) {
        self.push_scope();
        let mut consumed = vec![false; block.statements.len()];
        for (index, statement) in block.statements.iter_mut().enumerate() {
            if self.try_bind_static_statement(statement) {
                consumed[index] = true;
            } else {
                self.statement(statement, false);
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

    fn parameters(&mut self, parameters: &mut [crate::FunctionParameter]) {
        for parameter in parameters {
            if let Some(ty) = &mut parameter.ty {
                self.ty(ty);
            }
            if let Some(default) = &mut parameter.default {
                self.expr(default);
            }
            self.bind_runtime(&parameter.name);
        }
    }

    fn statement(&mut self, statement: &mut Stmt, top: bool) {
        if !self.charge(1, crate::cst::statement_span(statement)) {
            return;
        }
        match statement {
            Stmt::LetDestructure { .. } => {}
            Stmt::Global {
                name,
                type_annotation,
                value,
                span,
                ..
            } => {
                if let Some(ty) = type_annotation {
                    self.ty(ty);
                }
                if let Some(value) = value {
                    self.expr(value);
                }
                self.rename(name, *span);
            }
            Stmt::Let {
                name,
                type_annotation,
                value,
                ..
            } => {
                if let Some(ty) = type_annotation {
                    self.ty(ty);
                }
                self.expr(value);
                self.bind_runtime(name);
            }
            Stmt::LetTuple {
                pattern,
                type_annotation,
                value,
                ..
            } => {
                if let Some(ty) = type_annotation {
                    self.ty(ty);
                }
                self.expr(value);
                pattern.for_each_binding(|name, _, _| {
                    self.bind_runtime(name);
                });
            }
            Stmt::Function {
                name,
                type_parameters,
                bounds,
                witnesses,
                context_parameters,
                parameters,
                return_type,
                body,
                span,
                ..
            } => {
                if top {
                    self.rename(name, *span);
                }
                self.push_scope();
                for tp in type_parameters.iter() {
                    self.bind_runtime(tp);
                }
                for bound in bounds {
                    self.ty(&mut bound.protocol);
                }
                for witness in witnesses {
                    for ty in &mut witness.parameters {
                        self.ty(ty);
                    }
                    self.ty(&mut witness.result);
                }
                for param in context_parameters {
                    if let Some(ty) = &mut param.ty {
                        self.ty(ty);
                    }
                    self.bind_runtime(&param.name);
                }
                self.parameters(parameters);
                if let Some(ty) = return_type {
                    self.ty(ty);
                }
                self.block(body);
                self.pop_scope();
            }
            Stmt::Struct {
                name,
                type_parameters,
                ty,
                span,
                ..
            } => {
                if top {
                    self.rename(name, *span);
                }
                self.push_scope();
                for tp in type_parameters.iter() {
                    self.bind_runtime(tp);
                }
                self.ty(ty);
                self.pop_scope();
            }
            Stmt::TypeAlias {
                name,
                type_parameters,
                ty,
                span,
                ..
            } => {
                if top {
                    self.rename(name, *span);
                }
                self.push_scope();
                for tp in type_parameters.iter() {
                    self.bind_runtime(tp);
                }
                self.ty(ty);
                self.pop_scope();
            }
            Stmt::Enum {
                name,
                type_parameters,
                variants,
                span,
                ..
            } => {
                self.rename(name, *span);
                self.push_scope();
                for tp in type_parameters.iter() {
                    self.bind_runtime(tp);
                }
                for variant in variants {
                    for field in &mut variant.fields {
                        self.ty(field);
                    }
                }
                self.pop_scope();
            }
            Stmt::Extend {
                target,
                protocol,
                methods,
                ..
            } => {
                self.ty(target);
                if let Some(protocol) = protocol {
                    self.ty(protocol);
                }
                self.push_scope();
                self.bind_runtime("Self");
                for method in methods {
                    self.statement(method, false);
                }
                self.pop_scope();
            }
            Stmt::Protocol {
                name,
                type_parameters,
                methods,
                span,
                ..
            } => {
                self.rename(name, *span);
                self.push_scope();
                self.bind_runtime("Self");
                for tp in type_parameters.iter() {
                    self.bind_runtime(tp);
                }
                for method in methods {
                    self.statement(method, false);
                }
                self.pop_scope();
            }
            Stmt::Property {
                name,
                ty,
                getter,
                setter,
                instance,
                span,
                ..
            } => {
                if top {
                    self.rename(name, *span);
                }
                self.ty(ty);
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
                        crate::ast::IfLetClause::Let { pattern, value, .. } => {
                            self.expr(value);
                            pattern.for_each_binding(|name, _, _| {
                                self.bind_runtime(name);
                            });
                        }
                        crate::ast::IfLetClause::Condition(expr) => {
                            self.expr(expr);
                        }
                    }
                }
                self.block(body);
                self.pop_scope();
            }
            Stmt::Break { .. } | Stmt::Continue { .. } => {}
        }
    }

    fn ty(&mut self, ty: &mut TypeExpr) {
        if !self.charge(1, ty.span) {
            return;
        }
        let path = type_path(ty);
        if let Some(path) = &path
            && !self.charge_bytes(path.len(), ty.span)
        {
            return;
        }
        if let Some(mut path) = path {
            if let Some(resolved) = self.resolve_at_type_path(&path, ty.span) {
                ty.kind = TypeExprKind::Named(resolved);
                return;
            }
            if path.contains('.') && !self.local(path.split('.').next().unwrap_or(&path)) {
                self.resolve(&path, ty.span);
            }
            if (self.own.contains_key(&path) || self.visible.contains(path.as_str()))
                && !self.local(path.split('.').next().unwrap_or(&path))
            {
                self.rename(&mut path, ty.span);
                ty.kind = TypeExprKind::Named(path);
                return;
            }
        }
        match &mut ty.kind {
            TypeExprKind::Named(name) => {
                if let Some(resolved) = self.resolve_at_type_path(name, ty.span) {
                    *name = resolved;
                } else {
                    self.rename(name, ty.span);
                }
            }
            TypeExprKind::Applied { name, arguments } => {
                if let Some(resolved) = self.resolve_at_type_path(name, ty.span) {
                    *name = resolved;
                } else {
                    self.rename(name, ty.span);
                }
                for argument in arguments {
                    self.ty(argument);
                }
            }
            TypeExprKind::Member { object, .. } => self.ty(object),
            TypeExprKind::Qualified { owner, protocol } => {
                self.ty(owner);
                self.ty(protocol);
            }
            TypeExprKind::Tuple(values) | TypeExprKind::Union(values) => {
                for value in values {
                    self.ty(value);
                }
            }
            TypeExprKind::Function {
                contexts,
                receiver,
                parameters,
                result,
            } => {
                for context in contexts {
                    self.ty(context);
                }
                if let Some(receiver) = receiver {
                    self.ty(receiver);
                }
                for parameter in parameters {
                    self.ty(parameter);
                }
                self.ty(result);
            }
            TypeExprKind::Nullable(value) | TypeExprKind::List(value) => self.ty(value),
            TypeExprKind::Record(fields) => {
                for field in fields {
                    self.ty(&mut field.ty);
                    if let Some(default) = &mut field.default {
                        self.expr(default);
                    }
                }
            }
            TypeExprKind::Unit => {}
        }
    }

    fn expr(&mut self, expr: &mut Expr) {
        if !self.charge(1, expr.span) {
            return;
        }
        // Check `@...` module references and static `let m = @...` module bindings first.
        if let Some(resolved) = self.resolve_module_expr(expr) {
            match resolved {
                Some(ResolvedChain::FileModule { canonical, .. }) => {
                    *expr = Expr {
                        kind: ExprKind::ModuleValue(canonical),
                        span: expr.span,
                    };
                }
                Some(ResolvedChain::FolderNamespace { canonical }) => {
                    if canonical.is_empty() {
                        self.error(
                            "cannot use `@root` namespace as a Module value".into(),
                            expr.span,
                        );
                    } else {
                        self.error(
                            format!(
                                "cannot use folder namespace `{canonical}` as a Module value; reference a `.hks` module file instead"
                            ),
                            expr.span,
                        );
                    }
                    *expr = Expr {
                        kind: ExprKind::Unit,
                        span: expr.span,
                    };
                }
                Some(ResolvedChain::BuiltinStdFolder { canonical })
                | Some(ResolvedChain::BuiltinStdModule { canonical }) => {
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
                Some(ResolvedChain::BuiltinStdMember {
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
                Some(ResolvedChain::ExportedMember {
                    module_id,
                    canonical_symbol,
                    trailing_members,
                }) => {
                    self.record_member_use(module_id, &canonical_symbol);
                    let mut value = self.canonical_expression(canonical_symbol, expr.span);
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
                None => {
                    *expr = Expr {
                        kind: ExprKind::Unit,
                        span: expr.span,
                    };
                }
            }
            return;
        }
        if let ExprKind::Ident(name) = &mut expr.kind {
            if let Cow::Owned(resolved) = self.resolve(name, expr.span) {
                *expr = self.canonical_expression(resolved, expr.span);
            }
            return;
        }
        let path = expression_path(expr);
        if let Some(path) = &path
            && !self.charge_bytes(path.len(), expr.span)
        {
            return;
        }
        if let Some(path) = path {
            // Check destructured static member root (`let .{ alice } = @char; alice.say(...)`).
            let root = path.split('.').next().unwrap_or(&path);
            if !self.local(root) {
                match self.lookup_static(root).cloned() {
                    Some(StaticBinding::Member {
                        canonical,
                        module_id,
                    }) => {
                        self.record_member_use(module_id, &canonical);
                        let mut value = self.canonical_expression(canonical, expr.span);
                        for member in path[root.len()..].split('.').filter(|s| !s.is_empty()) {
                            value = Expr {
                                kind: ExprKind::Member {
                                    object: Box::new(value),
                                    name: member.into(),
                                },
                                span: expr.span,
                            };
                        }
                        *expr = value;
                        return;
                    }
                    Some(StaticBinding::BuiltinStdMember { canonical }) => {
                        let mut value = Expr {
                            kind: ExprKind::Ident(canonical),
                            span: expr.span,
                        };
                        for member in path[root.len()..].split('.').filter(|s| !s.is_empty()) {
                            value = Expr {
                                kind: ExprKind::Member {
                                    object: Box::new(value),
                                    name: member.into(),
                                },
                                span: expr.span,
                            };
                        }
                        *expr = value;
                        return;
                    }
                    _ => {}
                }
            }
            // Resolve the longest declared prefix, leaving object members as members.
            let mut prefix = path.as_str();
            loop {
                if self.own.contains_key(prefix) || self.visible.contains(prefix) {
                    let root = prefix.split('.').next().unwrap_or(prefix);
                    if !self.local(root) {
                        let mut resolved = prefix.to_owned();
                        self.rename(&mut resolved, expr.span);
                        let mut value = self.canonical_expression(resolved, expr.span);
                        for member in path[prefix.len()..].split('.').filter(|s| !s.is_empty()) {
                            value = Expr {
                                kind: ExprKind::Member {
                                    object: Box::new(value),
                                    name: member.into(),
                                },
                                span: expr.span,
                            };
                        }
                        *expr = value;
                        return;
                    }
                }
                let Some((shorter, _)) = prefix.rsplit_once('.') else {
                    break;
                };
                prefix = shorter;
            }
            if !self.local(root) {
                self.resolve(&path, expr.span);
            }
        }
        match &mut expr.kind {
            ExprKind::String { interpolations, env, .. } => {
                for interpolation in interpolations {
                    self.expr(interpolation);
                }
                // Canonicalize the reads; the authored `#env` text stays as written.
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
            ExprKind::Cast { value, ty, .. } => {
                self.expr(value);
                self.ty(ty);
            }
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
            ExprKind::StructLiteral(fields) => {
                for field in fields {
                    self.expr(&mut field.value);
                }
            }
            ExprKind::TypedStructLiteral { type_name, fields } => {
                if let Some(resolved) = self.resolve_at_type_path(type_name, expr.span) {
                    *type_name = resolved;
                } else {
                    self.rename(type_name, expr.span);
                }
                for field in fields {
                    self.expr(&mut field.value);
                }
            }
            ExprKind::Call {
                callee,
                type_arguments,
                arguments,
                trailing_block,
            } => {
                self.expr(callee);
                for ty in type_arguments {
                    self.ty(ty);
                }
                for argument in arguments {
                    self.expr(&mut argument.value);
                }
                if let Some(block) = trailing_block {
                    self.block(block);
                }
            }
            ExprKind::Lambda { parameters, body } => {
                self.push_scope();
                self.parameters(parameters);
                self.block(body);
                self.pop_scope();
            }
            ExprKind::Block(block) => self.block(block),
            ExprKind::If {
                condition,
                then_block,
                else_block,
            } => {
                self.expr(condition);
                self.block(then_block);
                if let Some(block) = else_block {
                    self.block(block);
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
                        crate::ast::IfLetClause::Let { pattern, value, .. } => {
                            self.expr(value);
                            pattern.for_each_binding(|name, _, _| {
                                self.bind_runtime(name);
                            });
                        }
                        crate::ast::IfLetClause::Condition(expr) => {
                            self.expr(expr);
                        }
                    }
                }
                self.block(then_block);
                self.pop_scope();
                if let Some(block) = else_block {
                    self.block(block);
                }
            }
            ExprKind::When { value, arms } => {
                self.expr(value);
                for arm in arms {
                    if let crate::ast::WhenPattern::Is { ty } = &mut arm.pattern {
                        self.ty(ty);
                    }
                    self.push_scope();
                    arm.for_each_binding(|binding, _, _| {
                        self.bind_runtime(binding);
                    });
                    if let Some(guard) = &mut arm.guard {
                        self.expr(guard);
                    }
                    self.block(&mut arm.body);
                    self.pop_scope();
                }
            }
            _ => {}
        }
    }
}

pub(crate) fn type_path(ty: &TypeExpr) -> Option<String> {
    if let TypeExprKind::Named(name) = &ty.kind {
        return Some(name.clone());
    }
    let mut parts = Vec::new();
    let mut ty = ty;
    loop {
        match &ty.kind {
            TypeExprKind::Named(name) => {
                parts.push(name.as_str());
                break;
            }
            TypeExprKind::Member { object, name } => {
                parts.push(name.as_str());
                ty = object;
            }
            _ => return None,
        }
    }
    parts.reverse();
    Some(parts.join("."))
}

pub(crate) fn expression_path(expr: &Expr) -> Option<String> {
    if let ExprKind::Ident(name) = &expr.kind {
        return Some(name.clone());
    }
    let mut parts = Vec::new();
    let mut expr = expr;
    loop {
        match &expr.kind {
            ExprKind::Ident(name) => {
                parts.push(name.as_str());
                break;
            }
            ExprKind::Member { object, name } => {
                parts.push(name.as_str());
                expr = object;
            }
            _ => return None,
        }
    }
    parts.reverse();
    Some(parts.join("."))
}
