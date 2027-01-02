//! String interpolation is ordinary, resumable expression bytecode.
//! Translatable text reads values only through typed `#env` paths and gets
//! deterministic auto-hashed IDs (or inline `#id[key]` overrides).
use super::{
    HirArena, HirArgument, HirBlock, HirExpr, HirExprKind, HirFunction, HirLiteral, HirStmt,
    HirStmtKind, HirWhenArm, Lowerer, ResolvedFunction, TranslatableText,
};
use crate::{CastMode, EnvReference, Expr, ExprKind, ScriptType, Span};
use std::collections::BTreeMap;

fn format_short_hash(hash: blake3::Hash) -> String {
    let bytes = hash.as_bytes();
    format!(
        "{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7]
    )
}

/// Deterministic 16-hex-char (64-bit) translation ID from clean `source` content.
pub fn auto_text_id(source: &str) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"hiraku-text-v2\0");
    hasher.update(source.as_bytes());
    format_short_hash(hasher.finalize())
}

/// A colon receiver may select a translatable speaker at runtime. Check
/// only the result expressions, never a string statement earlier in the arm.
pub(super) fn has_speaker_literal(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::String { value, interpolations, .. } => {
            !value.is_empty() && interpolations.is_empty()
        }
        ExprKind::If { then_block, else_block, .. }
        | ExprKind::IfLet { then_block, else_block, .. } => std::iter::once(then_block)
            .chain(else_block)
            .filter_map(|block| block.tail_expression())
            .any(has_speaker_literal),
        _ => false,
    }
}

/// `#env` reads must be a variable plus stored fields, never calls.
fn is_env_read(expression: &HirExpr<'_>) -> bool {
    match expression.kind {
        HirExprKind::Local(_) | HirExprKind::Global(_) => true,
        HirExprKind::NonNull(value) => is_env_read(value),
        HirExprKind::Member { object, safe: false, .. } => is_env_read(object),
        _ => false,
    }
}

fn is_native_text_scalar(ty: &ScriptType) -> bool {
    matches!(
        ty,
        ScriptType::String
            | ScriptType::Int
            | ScriptType::UInt
            | ScriptType::Float
            | ScriptType::Bool
    )
}

fn is_primitive_display(ty: &ScriptType) -> bool {
    matches!(
        ty,
        ScriptType::Int
            | ScriptType::UInt
            | ScriptType::Float
            | ScriptType::Bool
            | ScriptType::Duration
    )
}

impl<'hir, 'manifest> Lowerer<'hir, 'manifest> {
    fn never(&mut self, span: Span) -> &'hir HirExpr<'hir> {
        self.alloc_expression(HirExprKind::Literal(HirLiteral::Unit), ScriptType::Never, span)
    }

    /// A string literal where a `TextTemplate` is expected. Format strings
    /// (`f"..."`) stay eagerly interpolated Strings and are not translatable.
    pub(super) fn lower_text_literal(
        &mut self,
        text: &str,
        env: &[EnvReference],
        interpolations: &[Expr],
        span: Span,
    ) -> &'hir HirExpr<'hir> {
        if !interpolations.is_empty() {
            if self.require_text_ids {
                self.error(
                    "translatable text cannot use format string interpolation; read values with `#env.path` instead",
                    span,
                );
            }
            return self.lower_string(text, interpolations, span);
        }
        // `""` (narration's speaker, a cleared label) has nothing to translate.
        if text.is_empty() {
            return self.lower_string(text, interpolations, span);
        }
        let template = match hiraku_text::template::Template::parse(text) {
            Ok(template) => template,
            Err(error) => {
                self.error(format!("invalid rich text: {}", error.message), span);
                return self.never(span);
            }
        };
        let clean = template.source();
        let mut captures = Vec::new();
        for path in template.env_paths() {
            let fallback;
            let read = match env.iter().find(|reference| reference.path == path) {
                Some(reference) => &reference.value,
                None => {
                    fallback = crate::template::path_expression(path, span);
                    &fallback
                }
            };
            let mut value = self.lower_expression(read);
            let ty = self.expression_type(value).clone();
            if ty == ScriptType::Never {
                continue;
            }
            if !is_env_read(value) {
                self.error(format!("`#env.{path}` must read a variable and its stored fields; calls and computed properties are not allowed"), span);
            } else if !is_native_text_scalar(&ty) {
                value = self.lower_display_value(value, value.span, Some(path));
            }
            captures.push((self.arena.alloc_str(path) as &str, value));
        }
        let span_key = (span.start as usize, span.end as usize);
        self.text_specs.insert(span_key, template.id().cloned());
        self.texts.insert(span_key, TranslatableText {
            span,
            id: None,
            id_span: None,
            source: clean.to_owned(),
            env_paths: template.env_paths().map(str::to_owned).collect(),
        });
        self.alloc_expression(
            HirExprKind::TextTemplate {
                source: self.arena.alloc_str(clean),
                id: None,
                captures: self.arena.alloc_slice_copy(&captures),
            },
            ScriptType::TextTemplate,
            span,
        )
    }

    /// Assign final translation IDs in strict source byte order `(span.start, span.end)`
    /// and patch every `HirExprKind::TextTemplate` in `entry` and lowered functions.
    pub(super) fn resolve_text_ids(&mut self, entry: &mut &'hir HirBlock<'hir>) {
        if self.texts.is_empty() {
            return;
        }
        let mut resolved: BTreeMap<(usize, usize), &'hir str> = BTreeMap::new();
        let mut errors = Vec::new();
        for (&span_key, text) in &mut self.texts {
            let spec = self.text_specs.get(&span_key).and_then(Option::as_ref);
            let id = match spec {
                Some(hiraku_text::template::TextIdSpec::Explicit(key)) => key.clone(),
                None => auto_text_id(&text.source),
            };
            match self.text_ids.get(&id) {
                Some(first) if first != &text.source => {
                    errors.push((
                        format!("text id `{id}` already marks different text; an id may only repeat the same literal"),
                        text.span,
                    ));
                }
                Some(_) => {}
                None => {
                    self.text_ids.insert(id.clone(), text.source.clone());
                }
            }
            text.id = Some(id.clone());
            resolved.insert(span_key, self.arena.alloc_str(&id));
        }
        for (message, span) in errors {
            self.error(message, span);
        }
        *entry = patch_block(self.arena, entry, &resolved);
        for function in &mut self.lowered_functions {
            let body = patch_block(self.arena, function.body, &resolved);
            *function = HirFunction { body, ..*function };
        }
    }

    /// `{value:spec}` in a format string. The specifier was validated by the
    /// parser; here its operand type is checked against the static type.
    fn lower_format_spec(
        &mut self,
        value: &'hir HirExpr<'hir>,
        spec_text: &str,
        span: Span,
    ) -> &'hir HirExpr<'hir> {
        let spec = match crate::format_spec::FormatSpec::parse(spec_text) {
            Ok(spec) => spec,
            Err(message) => {
                self.error(message, span);
                return self.never(span);
            }
        };
        let ty = self.expression_type(value).clone();
        fn classify(ty: &ScriptType, spec: &crate::format_spec::FormatSpec) -> Result<(), ()> {
            match ty {
                ScriptType::Never => Ok(()),
                ScriptType::Int | ScriptType::UInt => Ok(()),
                ScriptType::Float if !spec.requires_integer() => Ok(()),
                ScriptType::String if !spec.requires_number() => Ok(()),
                ScriptType::Union(arms) => arms.iter().try_for_each(|arm| classify(arm, spec)),
                _ => Err(()),
            }
        }
        if classify(&ty, &spec).is_err() {
            let expected = if spec.requires_integer() {
                "Int or UInt"
            } else if spec.requires_number() {
                "Int, UInt or Float"
            } else {
                "Int, UInt, Float or String"
            };
            self.error(
                format!(
                    "format specifier `{spec_text}` expects {expected}, got {}; convert the value explicitly (for example with `.toString()`) or unwrap an optional first",
                    super::format_type_for_diagnostic(self, &ty)
                ),
                value.span,
            );
        }
        self.alloc_expression(
            HirExprKind::Intrinsic {
                operation: crate::intrinsics::Intrinsic::FormatValue(spec),
                argument: value,
            },
            ScriptType::String,
            span,
        )
    }

    pub(super) fn lower_string(
        &mut self,
        text: &str,
        interpolations: &[Expr],
        span: Span,
    ) -> &'hir HirExpr<'hir> {
        let mut remaining = text;
        let mut pieces = Vec::new();
        for expression in interpolations {
            if !self.charge_work(span) {
                return self.never(span);
            }
            let Some((prefix, rest)) = remaining.split_once("${") else {
                self.error("missing interpolation in string literal", span);
                return self.never(span);
            };
            let Some(end) = crate::template::expression_end(rest) else {
                self.error("unterminated string interpolation", span);
                return self.never(span);
            };
            pieces.push(self.alloc_expression(
                HirExprKind::Literal(HirLiteral::String(self.arena.alloc_str(prefix))),
                ScriptType::String,
                span,
            ));
            if let Some((inner, spec_text)) = crate::format_spec::as_spec_call(expression) {
                let value = self.lower_expression(inner);
                let piece = self.lower_format_spec(value, spec_text, span);
                pieces.push(piece);
                remaining = &rest[end + 1..];
                continue;
            }
            let value = self.lower_expression(expression);
            let piece = self.lower_display_value(value, value.span, None);
            pieces.push(piece);
            remaining = &rest[end + 1..];
        }
        pieces.push(self.alloc_expression(
            HirExprKind::Literal(HirLiteral::String(self.arena.alloc_str(remaining))),
            ScriptType::String,
            span,
        ));
        if pieces.len() == 1 {
            pieces[0]
        } else {
            self.alloc_expression(
                HirExprKind::JoinStrings(self.arena.alloc_slice_copy(&pieces)),
                ScriptType::String,
                span,
            )
        }
    }

    /// Lower an interpolated value (either `{expr}` in `f"..."` or `#env.path`
    /// in a `TextTemplate`) by requiring `Display` conformance and producing a
    /// `String` expression.
    fn lower_display_value(
        &mut self,
        value: &'hir HirExpr<'hir>,
        span: Span,
        env_path: Option<&str>,
    ) -> &'hir HirExpr<'hir> {
        let ty = self.expression_type(value).clone();
        match self.try_lower_display(value, &ty, span) {
            Ok(rendered) => rendered,
            Err(missing_ty) => {
                self.report_missing_display(&missing_ty, span, env_path);
                self.never(span)
            }
        }
    }

    /// Returns `Ok(string_expr)` if `ty` conforms to `Display`, or `Err(bad_ty)`
    /// naming the non-conforming type (either `ty` itself or the first failing
    /// arm of a union).
    fn try_lower_display(
        &mut self,
        value: &'hir HirExpr<'hir>,
        ty: &ScriptType,
        span: Span,
    ) -> Result<&'hir HirExpr<'hir>, ScriptType> {
        if matches!(ty, ScriptType::Never | ScriptType::String) {
            return Ok(value);
        }
        if is_primitive_display(ty) {
            return Ok(self.alloc_expression(
                HirExprKind::Intrinsic {
                    operation: crate::intrinsics::Intrinsic::ValueToString,
                    argument: value,
                },
                ScriptType::String,
                span,
            ));
        }
        if let ScriptType::TypeParameter(param) = ty {
            let to_string = self.symbol("toString");
            let found = self
                .witness_locals
                .iter()
                .find(|(witness, _)| {
                    witness.parameter == *param
                        && witness.protocol == "Display"
                        && witness.method == to_string
                })
                .cloned();
            if let Some((witness, local)) = found {
                let callee = self.alloc_expression(
                    HirExprKind::Local(local),
                    witness.signature,
                    span,
                );
                let arguments = self.arena.alloc_slice_copy(&[HirArgument {
                    label: None,
                    value,
                    span: value.span,
                }]);
                return Ok(self.alloc_expression(
                    HirExprKind::Call {
                        type_bindings: &[],
                        callee,
                        arguments,
                        function: ResolvedFunction::Dynamic,
                    },
                    ScriptType::String,
                    span,
                ));
            }
            return Err(ty.clone());
        }
        if let ScriptType::Union(arms) = ty {
            let concrete_arms: Vec<ScriptType> = arms
                .iter()
                .filter(|arm| !matches!(arm, ScriptType::Never))
                .cloned()
                .collect();
            if concrete_arms.is_empty() {
                return Ok(value);
            }
            // Fast path: every arm is String or a primitive handled by ValueToString.
            if concrete_arms
                .iter()
                .all(|arm| matches!(arm, ScriptType::String) || is_primitive_display(arm))
            {
                return Ok(self.alloc_expression(
                    HirExprKind::Intrinsic {
                        operation: crate::intrinsics::Intrinsic::ValueToString,
                        argument: value,
                    },
                    ScriptType::String,
                    span,
                ));
            }
            // Otherwise evaluate `value` once into a hidden local and dispatch by arm.
            let local = self.declare_hidden_local(ty.clone(), span);
            let bind_stmt = self.arena.alloc(HirStmt {
                kind: HirStmtKind::Let {
                    local,
                    value,
                    commit: None,
                },
                span,
            });
            let mut branch: Option<&'hir HirExpr<'hir>> = None;
            for (index, arm) in concrete_arms.iter().enumerate().rev() {
                let local_expr = self.alloc_expression(HirExprKind::Local(local), ty.clone(), span);
                let narrowed = self.alloc_expression(
                    HirExprKind::Cast {
                        value: local_expr,
                        target: self.arena.alloc(arm.clone()),
                        mode: CastMode::Forced,
                    },
                    arm.clone(),
                    span,
                );
                let formatted = self.try_lower_display(narrowed, arm, span)?;
                branch = Some(match branch {
                    None => formatted,
                    Some(else_expr) => {
                        let test_subject =
                            self.alloc_expression(HirExprKind::Local(local), ty.clone(), span);
                        let cond = self.alloc_expression(
                            HirExprKind::Cast {
                                value: test_subject,
                                target: self.arena.alloc(arm.clone()),
                                mode: CastMode::Is,
                            },
                            ScriptType::Bool,
                            span,
                        );
                        let then_stmt = self.arena.alloc(HirStmt {
                            kind: HirStmtKind::Expr(formatted),
                            span,
                        });
                        let else_stmt = self.arena.alloc(HirStmt {
                            kind: HirStmtKind::Expr(else_expr),
                            span,
                        });
                        let then_block = self.arena.alloc(HirBlock {
                            statements: self.arena.alloc_slice_copy(&[then_stmt]),
                            span,
                        });
                        let else_block = self.arena.alloc(HirBlock {
                            statements: self.arena.alloc_slice_copy(&[else_stmt]),
                            span,
                        });
                        let _ = index;
                        self.alloc_expression(
                            HirExprKind::If {
                                condition: cond,
                                then_block,
                                else_block,
                            },
                            ScriptType::String,
                            span,
                        )
                    }
                });
            }
            let result_expr = branch.unwrap();
            let result_stmt = self.arena.alloc(HirStmt {
                kind: HirStmtKind::Expr(result_expr),
                span,
            });
            let block = self.arena.alloc(HirBlock {
                statements: self.arena.alloc_slice_copy(&[bind_stmt, result_stmt]),
                span,
            });
            return Ok(self.alloc_inline_block(block, ScriptType::String, span));
        }
        // Nominal `extend T: Display` lookup (local or imported).
        let owner = self.types.intern(ty.clone());
        if let Some(function) = self.find_local_protocol_method(owner, "Display", "toString", None)
        {
            return Ok(self.accessor_call(function, &[value], span));
        }
        if let Some(symbol) =
            self.find_external_protocol_method(owner, "Display", "toString", None)
        {
            return Ok(self.external_accessor_call(symbol, &[value], span));
        }
        Err(ty.clone())
    }

    fn report_missing_display(&mut self, ty: &ScriptType, span: Span, env_path: Option<&str>) {
        let ty_name = super::format_type_for_diagnostic(self, ty);
        let subject = match env_path {
            Some(path) => format!("`#env.{path}` of type `{ty_name}`"),
            None => format!("value of type `{ty_name}`"),
        };
        let hint = match ty {
            ScriptType::Optional(_) => {
                "unwrap the optional first or provide a fallback with `?:` (e.g. `x ?: \"...\"`)"
                    .to_owned()
            }
            ScriptType::Any => {
                "cast `Any` explicitly with `as!` or `as?` before interpolating".to_owned()
            }
            ScriptType::Callable { .. } | ScriptType::Function => {
                "call the function first (e.g. `f()`) instead of interpolating the function value"
                    .to_owned()
            }
            ScriptType::TypeParameter(param) => {
                let name = self.symbols.resolve(*param).unwrap_or("T");
                format!("add a `Display` bound such as `<{name}: Display>`")
            }
            _ => format!("implement `extend {ty_name}: Display {{ fn toString(self) -> String {{ ... }} }}` or convert it explicitly"),
        };
        self.error(
            format!("{subject} does not conform to `Display` and cannot be interpolated; {hint}"),
            span,
        );
    }
}

fn patch_block<'hir>(
    arena: &'hir HirArena,
    block: &'hir HirBlock<'hir>,
    resolved: &BTreeMap<(usize, usize), &'hir str>,
) -> &'hir HirBlock<'hir> {
    let mut changed = false;
    let mut statements = Vec::with_capacity(block.statements.len());
    for &stmt in block.statements {
        let next = patch_stmt(arena, stmt, resolved);
        if !std::ptr::eq(next, stmt) {
            changed = true;
        }
        statements.push(next);
    }
    if !changed {
        return block;
    }
    arena.alloc(HirBlock {
        statements: arena.alloc_slice_copy(&statements),
        span: block.span,
    })
}

fn patch_stmt<'hir>(
    arena: &'hir HirArena,
    stmt: &'hir HirStmt<'hir>,
    resolved: &BTreeMap<(usize, usize), &'hir str>,
) -> &'hir HirStmt<'hir> {
    let kind = match stmt.kind {
        HirStmtKind::Return(value) => {
            let next = value.map(|expr| patch_expr(arena, expr, resolved));
            if value.zip(next).is_none_or(|(a, b)| std::ptr::eq(a, b)) {
                return stmt;
            }
            HirStmtKind::Return(next)
        }
        HirStmtKind::Let { local, value, commit } => {
            let next_value = patch_expr(arena, value, resolved);
            let next_commit = commit.map(|expr| patch_expr(arena, expr, resolved));
            if std::ptr::eq(next_value, value)
                && commit.zip(next_commit).is_none_or(|(a, b)| std::ptr::eq(a, b))
            {
                return stmt;
            }
            HirStmtKind::Let {
                local,
                value: next_value,
                commit: next_commit,
            }
        }
        HirStmtKind::Global { global, value, commit } => {
            let next_value = value.map(|expr| patch_expr(arena, expr, resolved));
            let next_commit = commit.map(|expr| patch_expr(arena, expr, resolved));
            if value.zip(next_value).is_none_or(|(a, b)| std::ptr::eq(a, b))
                && commit.zip(next_commit).is_none_or(|(a, b)| std::ptr::eq(a, b))
            {
                return stmt;
            }
            HirStmtKind::Global {
                global,
                value: next_value,
                commit: next_commit,
            }
        }
        HirStmtKind::Assign { target, value } => {
            let next_value = patch_expr(arena, value, resolved);
            if std::ptr::eq(next_value, value) {
                return stmt;
            }
            HirStmtKind::Assign {
                target,
                value: next_value,
            }
        }
        HirStmtKind::Expr(value) => {
            let next_value = patch_expr(arena, value, resolved);
            if std::ptr::eq(next_value, value) {
                return stmt;
            }
            HirStmtKind::Expr(next_value)
        }
        HirStmtKind::If {
            condition,
            then_block,
            else_block,
        } => {
            let next_cond = patch_expr(arena, condition, resolved);
            let next_then = patch_block(arena, then_block, resolved);
            let next_else = else_block.map(|block| patch_block(arena, block, resolved));
            if std::ptr::eq(next_cond, condition)
                && std::ptr::eq(next_then, then_block)
                && else_block.zip(next_else).is_none_or(|(a, b)| std::ptr::eq(a, b))
            {
                return stmt;
            }
            HirStmtKind::If {
                condition: next_cond,
                then_block: next_then,
                else_block: next_else,
            }
        }
        HirStmtKind::While { condition, body } => {
            let next_cond = patch_expr(arena, condition, resolved);
            let next_body = patch_block(arena, body, resolved);
            if std::ptr::eq(next_cond, condition) && std::ptr::eq(next_body, body) {
                return stmt;
            }
            HirStmtKind::While {
                condition: next_cond,
                body: next_body,
            }
        }
        HirStmtKind::Break | HirStmtKind::Continue => return stmt,
    };
    arena.alloc(HirStmt {
        kind,
        span: stmt.span,
    })
}

fn patch_exprs<'hir>(
    arena: &'hir HirArena,
    values: &'hir [&'hir HirExpr<'hir>],
    resolved: &BTreeMap<(usize, usize), &'hir str>,
) -> Option<&'hir [&'hir HirExpr<'hir>]> {
    let mut changed = false;
    let mut next = Vec::with_capacity(values.len());
    for &expr in values {
        let patched = patch_expr(arena, expr, resolved);
        if !std::ptr::eq(patched, expr) {
            changed = true;
        }
        next.push(patched);
    }
    changed.then(|| arena.alloc_slice_copy(&next))
}

fn patch_expr<'hir>(
    arena: &'hir HirArena,
    expr: &'hir HirExpr<'hir>,
    resolved: &BTreeMap<(usize, usize), &'hir str>,
) -> &'hir HirExpr<'hir> {
    let kind = match expr.kind {
        HirExprKind::TextTemplate {
            source,
            id,
            captures,
        } => {
            let span_key = (expr.span.start as usize, expr.span.end as usize);
            let next_id = resolved.get(&span_key).copied().or(id);
            let mut changed = next_id != id;
            let mut next_captures = Vec::with_capacity(captures.len());
            for &(path, value) in captures {
                let patched = patch_expr(arena, value, resolved);
                if !std::ptr::eq(patched, value) {
                    changed = true;
                }
                next_captures.push((path, patched));
            }
            if !changed {
                return expr;
            }
            HirExprKind::TextTemplate {
                source,
                id: next_id,
                captures: arena.alloc_slice_copy(&next_captures),
            }
        }
        HirExprKind::If { condition, then_block, else_block } => {
            let next_cond = patch_expr(arena, condition, resolved);
            let next_then = patch_block(arena, then_block, resolved);
            let next_else = patch_block(arena, else_block, resolved);
            if std::ptr::eq(next_cond, condition)
                && std::ptr::eq(next_then, then_block)
                && std::ptr::eq(next_else, else_block)
            {
                return expr;
            }
            HirExprKind::If {
                condition: next_cond,
                then_block: next_then,
                else_block: next_else,
            }
        }
        HirExprKind::When {
            value,
            type_name,
            arms,
        } => {
            let next_value = patch_expr(arena, value, resolved);
            let mut changed = !std::ptr::eq(next_value, value);
            let mut next_arms = Vec::with_capacity(arms.len());
            for &arm in arms {
                let next_body = patch_block(arena, arm.body, resolved);
                if !std::ptr::eq(next_body, arm.body) {
                    changed = true;
                }
                next_arms.push(HirWhenArm {
                    body: next_body,
                    ..arm
                });
            }
            if !changed {
                return expr;
            }
            HirExprKind::When {
                value: next_value,
                type_name,
                arms: arena.alloc_slice_copy(&next_arms),
            }
        }
        HirExprKind::Intrinsic {
            operation,
            argument,
        } => {
            let next = patch_expr(arena, argument, resolved);
            if std::ptr::eq(next, argument) {
                return expr;
            }
            HirExprKind::Intrinsic {
                operation,
                argument: next,
            }
        }
        HirExprKind::BinaryIntrinsic {
            operation,
            left,
            right,
        } => {
            let next_left = patch_expr(arena, left, resolved);
            let next_right = patch_expr(arena, right, resolved);
            if std::ptr::eq(next_left, left) && std::ptr::eq(next_right, right) {
                return expr;
            }
            HirExprKind::BinaryIntrinsic {
                operation,
                left: next_left,
                right: next_right,
            }
        }
        HirExprKind::GuardNever(inner) => {
            let next = patch_expr(arena, inner, resolved);
            if std::ptr::eq(next, inner) {
                return expr;
            }
            HirExprKind::GuardNever(next)
        }
        HirExprKind::UnaryMinus(inner) => {
            let next = patch_expr(arena, inner, resolved);
            if std::ptr::eq(next, inner) {
                return expr;
            }
            HirExprKind::UnaryMinus(next)
        }
        HirExprKind::Member {
            object,
            member,
            safe,
            optional_field,
        } => {
            let next = patch_expr(arena, object, resolved);
            if std::ptr::eq(next, object) {
                return expr;
            }
            HirExprKind::Member {
                object: next,
                member,
                safe,
                optional_field,
            }
        }
        HirExprKind::TupleIndex {
            object,
            index,
            safe,
        } => {
            let next = patch_expr(arena, object, resolved);
            if std::ptr::eq(next, object) {
                return expr;
            }
            HirExprKind::TupleIndex {
                object: next,
                index,
                safe,
            }
        }
        HirExprKind::NonNull(inner) => {
            let next = patch_expr(arena, inner, resolved);
            if std::ptr::eq(next, inner) {
                return expr;
            }
            HirExprKind::NonNull(next)
        }
        HirExprKind::OptionalSome(inner) => {
            let next = patch_expr(arena, inner, resolved);
            if std::ptr::eq(next, inner) {
                return expr;
            }
            HirExprKind::OptionalSome(next)
        }
        HirExprKind::Cast {
            value,
            target,
            mode,
        } => {
            let next = patch_expr(arena, value, resolved);
            if std::ptr::eq(next, value) {
                return expr;
            }
            HirExprKind::Cast {
                value: next,
                target,
                mode,
            }
        }
        HirExprKind::AutoOp { op, value, target } => {
            let next = value.map(|inner| patch_expr(arena, inner, resolved));
            if value.zip(next).is_none_or(|(a, b)| std::ptr::eq(a, b)) {
                return expr;
            }
            HirExprKind::AutoOp {
                op,
                value: next,
                target,
            }
        }
        HirExprKind::Call {
            type_bindings,
            callee,
            arguments,
            function,
        } => {
            let next_callee = patch_expr(arena, callee, resolved);
            let mut changed = !std::ptr::eq(next_callee, callee);
            let mut next_args = Vec::with_capacity(arguments.len());
            for &arg in arguments {
                let next_value = patch_expr(arena, arg.value, resolved);
                if !std::ptr::eq(next_value, arg.value) {
                    changed = true;
                }
                next_args.push(HirArgument {
                    value: next_value,
                    ..arg
                });
            }
            if !changed {
                return expr;
            }
            HirExprKind::Call {
                type_bindings,
                callee: next_callee,
                arguments: arena.alloc_slice_copy(&next_args),
                function,
            }
        }
        HirExprKind::Tuple(values) => match patch_exprs(arena, values, resolved) {
            Some(next) => HirExprKind::Tuple(next),
            None => return expr,
        },
        HirExprKind::List(values) => match patch_exprs(arena, values, resolved) {
            Some(next) => HirExprKind::List(next),
            None => return expr,
        },
        HirExprKind::JoinStrings(values) => match patch_exprs(arena, values, resolved) {
            Some(next) => HirExprKind::JoinStrings(next),
            None => return expr,
        },
        HirExprKind::Variant {
            type_name,
            variant,
            values,
        } => match patch_exprs(arena, values, resolved) {
            Some(next) => HirExprKind::Variant {
                type_name,
                variant,
                values: next,
            },
            None => return expr,
        },
        HirExprKind::Map { type_name, fields } => {
            let mut changed = false;
            let mut next_fields = Vec::with_capacity(fields.len());
            for &(name, value) in fields {
                let next_value = patch_expr(arena, value, resolved);
                if !std::ptr::eq(next_value, value) {
                    changed = true;
                }
                next_fields.push((name, next_value));
            }
            if !changed {
                return expr;
            }
            HirExprKind::Map {
                type_name,
                fields: arena.alloc_slice_copy(&next_fields),
            }
        }
        HirExprKind::Lambda {
            parameters,
            body,
            return_value,
        } => {
            let next_body = patch_block(arena, body, resolved);
            if std::ptr::eq(next_body, body) {
                return expr;
            }
            HirExprKind::Lambda {
                parameters,
                body: next_body,
                return_value,
            }
        }
        HirExprKind::Block(block) => {
            let next_block = patch_block(arena, block, resolved);
            if std::ptr::eq(next_block, block) {
                return expr;
            }
            HirExprKind::Block(next_block)
        }
        HirExprKind::Binary { left, op, right } => {
            let next_left = patch_expr(arena, left, resolved);
            let next_right = patch_expr(arena, right, resolved);
            if std::ptr::eq(next_left, left) && std::ptr::eq(next_right, right) {
                return expr;
            }
            HirExprKind::Binary {
                left: next_left,
                op,
                right: next_right,
            }
        }
        HirExprKind::Literal(_)
        | HirExprKind::Local(_)
        | HirExprKind::Global(_)
        | HirExprKind::Function(_)
        | HirExprKind::Builtin(_)
        | HirExprKind::Selector(_)
        | HirExprKind::Symbol(_)
        | HirExprKind::Unresolved(_) => return expr,
    };
    arena.alloc(HirExpr {
        kind,
        ty: expr.ty,
        span: expr.span,
    })
}
