//! Lexical module imports are resolved before HIR construction. Runtime names are canonical.
use crate::{CompileError, Expr, ExprKind, Program, Span, Stmt, TypeExpr, TypeExprKind};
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

pub(crate) struct Scope<'a> {
    own: BTreeMap<String, String>,
    aliases: BTreeMap<&'a str, BTreeSet<&'a str>>,
    visible: BTreeSet<Arc<str>>,
    namespaces: &'a BTreeMap<String, usize>,
    native_functions: &'a BTreeSet<String>,
    locals: Vec<BTreeSet<String>>,
    errors: Vec<CompileError>,
    budget: &'a Budget,
    exhausted: bool,
}

impl<'a> Scope<'a> {
    pub(crate) fn new(
        program: &Program,
        namespace: Option<&str>,
        exports: &'a [BTreeSet<Arc<str>>],
        names: &'a BTreeMap<String, usize>,
        natives: &crate::BuiltinManifest,
        native_functions: &'a BTreeSet<String>,
        native_globals: &'a BTreeSet<Arc<str>>,
        budget: &'a Budget,
    ) -> Result<(Self, Vec<usize>), Vec<CompileError>> {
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
            .work(native_globals.len(), Span { start: 0, end: 0 })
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
        let mut scope = Self {
            own,
            aliases: BTreeMap::new(),
            visible: native_globals.clone(),
            namespaces: names,
            native_functions,
            locals: Vec::new(),
            errors: Vec::new(),
            budget,
            exhausted: false,
        };
        let mut dependencies = BTreeSet::new();
        for statement in &program.statements {
            let Stmt::Import {
                path,
                wildcard,
                span,
            } = statement
            else {
                continue;
            };
            let path_bytes = path
                .iter()
                .fold(path.len(), |bytes, part| bytes.saturating_add(part.len()));
            if !scope.charge_bytes(path_bytes.saturating_mul(2).saturating_add(1), *span) {
                return Err(scope.errors);
            }
            let imported = path.join(".");
            let prefix = format!("{imported}.");
            let native_exact = native_functions.get(&imported);
            // The catalog is ordered: visit only this namespace, not every
            // native name again for every import in every source module.
            let native_descendants = native_functions
                .range::<str, _>((
                    std::ops::Bound::Included(prefix.as_str()),
                    std::ops::Bound::Unbounded,
                ))
                .take_while(|name| name.starts_with(&prefix));
            let has_native = native_exact.is_some() || native_descendants.clone().next().is_some();
            if let Some((&id, member)) = crate::project::import_owner(names, &imported, *wildcard) {
                if member.is_some() {
                    if let Some(canonical) = exports[id].get(imported.as_str()) {
                        dependencies.insert(id);
                        scope.visible.insert(Arc::clone(canonical));
                        let local = canonical.rsplit('.').next().unwrap();
                        scope
                            .aliases
                            .entry(local)
                            .or_default()
                            .insert(canonical.as_ref());
                    } else if native_exact.is_none() {
                        scope.error(format!("module does not export `{imported}`"), *span);
                    }
                } else {
                    dependencies.insert(id);
                    let per_name = if *wildcard { 3 } else { 1 };
                    if !scope.charge(exports[id].len().saturating_mul(per_name), *span)
                        || (*wildcard
                            && !scope.charge_bytes(
                                exports[id].len().saturating_mul(prefix.len()),
                                *span,
                            ))
                    {
                        return Err(scope.errors);
                    }
                    scope.visible.extend(exports[id].iter().cloned());
                    if *wildcard {
                        for name in &exports[id] {
                            if let Some(local) = name.strip_prefix(&prefix) {
                                scope
                                    .aliases
                                    .entry(local)
                                    .or_default()
                                    .insert(name.as_ref());
                            }
                        }
                    }
                }
            } else if !has_native {
                if let Some(replacement) = natives.removed_function(&imported) {
                    scope.error(
                        format!("removed function `{imported}`; use {replacement}"),
                        *span,
                    );
                } else {
                    scope.error(
                        format!(
                            "unknown module `{imported}`; only declared libraries can be imported"
                        ),
                        *span,
                    );
                }
            }
            let native_names = native_exact
                .into_iter()
                .chain(native_descendants.take(if *wildcard { usize::MAX } else { 0 }));
            for name in native_names {
                if !scope.charge(2, *span) || !scope.charge_bytes(prefix.len(), *span) {
                    return Err(scope.errors);
                }
                if *wildcard {
                    if let Some(local) = name.strip_prefix(&prefix) {
                        scope
                            .aliases
                            .entry(local)
                            .or_default()
                            .insert(name.as_str());
                    }
                } else if name == &imported {
                    scope
                        .aliases
                        .entry(name.rsplit('.').next().unwrap())
                        .or_default()
                        .insert(name.as_str());
                }
            }
        }
        Ok((scope, dependencies.into_iter().collect()))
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
    fn resolve<'n>(&mut self, name: &'n str, span: Span) -> Cow<'n, str> {
        if !self.charge_bytes(name.len().saturating_add(1), span) {
            return Cow::Borrowed(name);
        }
        let root = name.split('.').next().unwrap_or(name);
        if self.local(root) {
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
        if let Some(candidates) = self.aliases.get(name) {
            if candidates.len() == 1 {
                let resolved = candidates.first().unwrap();
                if *resolved == name {
                    return Cow::Borrowed(name);
                }
                if let Err(error) = self.budget.bytes(resolved.len(), span) {
                    self.errors.push(error);
                    self.exhausted = true;
                    return Cow::Borrowed(name);
                }
                return Cow::Owned((*resolved).to_owned());
            }
            self.error(
                format!("ambiguous imported name `{name}`; qualify its module"),
                span,
            );
            return Cow::Borrowed(name);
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
                format!("`{name}` is not visible; import its module and use an exported member"),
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
                kind: ExprKind::Ident(parts.next().unwrap().into()),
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

    pub(crate) fn normalize(
        mut self,
        program: &mut Program,
    ) -> Result<BTreeSet<Arc<str>>, Vec<CompileError>> {
        self.locals.push(BTreeSet::new());
        program
            .statements
            .retain(|stmt| !matches!(stmt, Stmt::Import { .. }));
        for statement in &mut program.statements {
            self.statement(statement, true);
        }
        if self.errors.is_empty() {
            Ok(self.visible)
        } else {
            Err(self.errors)
        }
    }

    fn block(&mut self, block: &mut crate::Block) {
        self.locals.push(BTreeSet::new());
        for statement in &mut block.statements {
            self.statement(statement, false);
        }
        self.locals.pop();
    }
    fn bind(&mut self, name: &str) {
        if !self.charge_bytes(name.len().saturating_add(1), Span { start: 0, end: 0 }) {
            return;
        }
        if let Some(scope) = self.locals.last_mut() {
            scope.insert(name.into());
        }
    }
    fn parameters(&mut self, parameters: &mut [crate::FunctionParameter]) {
        for parameter in parameters {
            if let Some(ty) = &mut parameter.ty {
                self.ty(ty);
            }
            self.bind(&parameter.name);
        }
    }
    fn statement(&mut self, statement: &mut Stmt, top: bool) {
        if !self.charge(1, crate::cst::statement_span(statement)) {
            return;
        }
        match statement {
            Stmt::Import { .. } => {}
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
                self.bind(name);
            }
            Stmt::Function {
                name,
                type_parameters,
                bounds,
                witnesses,
                parameters,
                return_type,
                body,
                span,
                ..
            } => {
                if top {
                    self.rename(name, *span);
                }
                self.locals.push(type_parameters.iter().cloned().collect());
                for bound in bounds {
                    self.ty(&mut bound.protocol);
                }
                for witness in witnesses {
                    for ty in &mut witness.parameters {
                        self.ty(ty);
                    }
                    self.ty(&mut witness.result);
                }
                self.parameters(parameters);
                if let Some(ty) = return_type {
                    self.ty(ty);
                }
                self.block(body);
                self.locals.pop();
            }
            Stmt::Struct {
                name,
                type_parameters,
                ty,
                span,
                ..
            }
            | Stmt::TypeAlias {
                name,
                type_parameters,
                ty,
                span,
                ..
            } => {
                self.rename(name, *span);
                self.locals.push(type_parameters.iter().cloned().collect());
                self.ty(ty);
                self.locals.pop();
            }
            Stmt::Enum {
                name,
                type_parameters,
                variants,
                span,
                ..
            } => {
                self.rename(name, *span);
                self.locals.push(type_parameters.iter().cloned().collect());
                for variant in variants {
                    for field in &mut variant.fields {
                        self.ty(field);
                    }
                }
                self.locals.pop();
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
                for method in methods {
                    self.statement(method, false);
                }
            }
            Stmt::Protocol {
                name,
                type_parameters,
                methods,
                span,
                ..
            } => {
                self.rename(name, *span);
                self.locals.push(type_parameters.iter().cloned().collect());
                for method in methods {
                    self.statement(method, false);
                }
                self.locals.pop();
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
                self.locals.push(BTreeSet::new());
                if *instance {
                    self.bind("self");
                }
                self.block(getter);
                if let Some((name, body)) = setter {
                    self.bind(name);
                    self.block(body);
                }
                self.locals.pop();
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
            Stmt::If {
                condition,
                then_block,
                else_block,
                ..
            } => {
                self.expr(condition);
                self.block(then_block);
                if let Some(block) = else_block {
                    self.block(block);
                }
            }
            Stmt::While {
                condition, body, ..
            } => {
                self.expr(condition);
                self.block(body);
            }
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
            if path.contains('.') && !self.local(path.split('.').next().unwrap_or(&path)) {
                self.resolve(&path, ty.span);
            }
            if (self.own.contains_key(&path)
                || self.aliases.contains_key(path.as_str())
                || self.visible.contains(path.as_str()))
                && !self.local(path.split('.').next().unwrap_or(&path))
            {
                self.rename(&mut path, ty.span);
                ty.kind = TypeExprKind::Named(path);
                return;
            }
        }
        match &mut ty.kind {
            TypeExprKind::Named(name) => self.rename(name, ty.span),
            TypeExprKind::Applied { name, arguments } => {
                self.rename(name, ty.span);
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
            TypeExprKind::Function { parameters, result } => {
                for parameter in parameters {
                    self.ty(parameter);
                }
                self.ty(result);
            }
            TypeExprKind::Nullable(value)
            | TypeExprKind::List(value)
            | TypeExprKind::Binding(value) => self.ty(value),
            TypeExprKind::Record(fields) => {
                for field in fields {
                    self.ty(&mut field.ty);
                }
            }
            TypeExprKind::Unit => {}
        }
    }
    fn expr(&mut self, expr: &mut Expr) {
        if !self.charge(1, expr.span) {
            return;
        }
        // Identifiers already own their spelling. Resolve once and replace only
        // an actual alias, instead of copying a path and resolving it twice.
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
            // Resolve the longest declared prefix, leaving object members as members.
            let mut prefix = path.as_str();
            loop {
                if self.own.contains_key(prefix)
                    || self.aliases.contains_key(prefix)
                    || self.visible.contains(prefix)
                {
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
            if !self.local(path.split('.').next().unwrap_or(&path)) {
                self.resolve(&path, expr.span);
            }
        }
        match &mut expr.kind {
            ExprKind::String { value, env, .. } => {
                if let Some(rewritten) = self.template(value, expr.span) {
                    *value = rewritten;
                }
                // Canonicalize the reads; the authored `#env` text stays as written.
                for reference in env {
                    self.expr(&mut reference.value);
                }
            }
            ExprKind::Member { object, .. }
            | ExprKind::SafeMember { object, .. }
            | ExprKind::Binding(object)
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
                self.rename(type_name, expr.span);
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
                self.locals.push(BTreeSet::new());
                self.parameters(parameters);
                self.block(body);
                self.locals.pop();
            }
            ExprKind::Block(block) => self.block(block),
            ExprKind::When { value, arms } => {
                self.expr(value);
                for arm in arms {
                    self.locals.push(arm.bindings.iter().cloned().collect());
                    self.block(&mut arm.body);
                    self.locals.pop();
                }
            }
            _ => {}
        }
    }
    fn template(&mut self, text: &str, span: Span) -> Option<String> {
        // Literal text is already source-byte admitted. Do not copy it merely
        // because its enclosing program needs namespace normalization.
        if !text.contains("${") {
            return None;
        }
        if text
            .match_indices("${")
            .take(crate::limits::MAX_SYNTAX_NODES / 4 + 1)
            .count()
            > crate::limits::MAX_SYNTAX_NODES / 4
        {
            self.error("interpolation syntax work budget exceeded".into(), span);
            self.exhausted = true;
            return None;
        }
        if !self.charge_bytes(text.len(), span) {
            return None;
        }
        let mut result = String::new();
        let mut rest = text;
        while let Some(start) = rest.find("${") {
            result.push_str(&rest[..start + 2]);
            let expression = &rest[start + 2..];
            let Some(end) = crate::template::expression_end(expression) else {
                result.push_str(expression);
                return Some(result);
            };
            let source = &expression[..end];
            // Lexical rewriting preserves authored formatting and string literals. Only roots
            // are rewritten; member labels and argument labels are never imported names.
            let mut offset = 0;
            let mut previous_dot = false;
            let mut tokens = Vec::new();
            for token in crate::lex::tokenize(source) {
                if tokens.len() >= crate::limits::MAX_SYNTAX_NODES {
                    self.error("interpolation syntax work budget exceeded".into(), span);
                    self.exhausted = true;
                    return None;
                }
                if !self.charge(1, span) {
                    return None;
                }
                tokens.push(token);
            }
            for (index, token) in tokens.iter().enumerate() {
                let word = &source[offset..offset + token.len as usize];
                offset += token.len as usize;
                let is_ident = matches!(token.kind, crate::lex::TokenKind::Ident);
                let next_colon = tokens[index + 1..]
                    .iter()
                    .find(|token| !matches!(token.kind, crate::lex::TokenKind::Whitespace))
                    .is_some_and(|token| matches!(token.kind, crate::lex::TokenKind::Colon));
                if is_ident && !previous_dot && !next_colon {
                    result.push_str(&self.resolve(word, span));
                } else {
                    result.push_str(word);
                }
                if !matches!(token.kind, crate::lex::TokenKind::Whitespace) {
                    previous_dot = matches!(token.kind, crate::lex::TokenKind::Dot);
                }
            }
            result.push('}');
            rest = &expression[end + 1..];
        }
        result.push_str(rest);
        Some(result)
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
