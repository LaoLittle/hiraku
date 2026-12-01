//! String interpolation is ordinary, resumable expression bytecode.
//! Translatable text reads values only through typed `#env` paths.
use super::{HirExpr, HirExprKind, HirLiteral, Lowerer, TranslatableText};
use crate::{EnvReference, ScriptType, Span, Stmt, TextId};

/// `#env` reads must be a variable plus stored fields, never calls.
fn is_env_read(expression: &HirExpr<'_>) -> bool {
    match expression.kind {
        HirExprKind::Local(_) | HirExprKind::Global(_) => true,
        HirExprKind::NonNull(value) => is_env_read(value),
        HirExprKind::Member { object, safe: false, .. } => is_env_read(object),
        _ => false,
    }
}

fn is_text_scalar(ty: &ScriptType) -> bool {
    let scalar = |ty: &ScriptType| {
        matches!(ty, ScriptType::String | ScriptType::Int | ScriptType::UInt | ScriptType::Float | ScriptType::Bool)
    };
    match ty {
        ScriptType::Optional(inner) => scalar(inner),
        ty => scalar(ty),
    }
}

impl<'hir, 'manifest> Lowerer<'hir, 'manifest> {
    fn never(&mut self, span: Span) -> &'hir HirExpr<'hir> {
        self.alloc_expression(HirExprKind::Literal(HirLiteral::Unit), ScriptType::Never, span)
    }

    /// A string literal where a `String` is expected.
    pub(super) fn lower_plain_string(&mut self, text: &str, id: Option<&TextId>, span: Span) -> &'hir HirExpr<'hir> {
        if let Some(id) = id {
            self.error(
                format!("`@id(\"{}\")` marks translatable text, but this literal is a plain String here", id.value),
                id.span,
            );
        }
        self.lower_string(text, span)
    }

    /// A string literal where a `TextTemplate` is expected. A `${...}` literal
    /// stays an eagerly interpolated String and is not translatable.
    pub(super) fn lower_text_literal(
        &mut self,
        text: &str,
        id: Option<&TextId>,
        env: &[EnvReference],
        span: Span,
    ) -> &'hir HirExpr<'hir> {
        if text.contains("${") {
            if let Some(id) = id {
                self.error(
                    "`@id` cannot mark a `${...}` literal: it is an interpolated String, not translatable text; read values with `#env.path` instead",
                    id.span,
                );
            } else if self.require_text_ids {
                self.error(
                    "translatable text cannot use `${...}` interpolation; read values with `#env.path` instead",
                    span,
                );
            }
            return self.lower_string(text, span);
        }
        // `""` (narration's speaker, a cleared label) has nothing to translate.
        if text.is_empty() && id.is_none() {
            return self.lower_string(text, span);
        }
        let template = match hiraku_text::template::Template::parse(text) {
            Ok(template) => template,
            Err(error) => {
                self.error(format!("invalid rich text: {}", error.message), span);
                return self.never(span);
            }
        };
        match id {
            Some(id) => match self.text_ids.get(&id.value) {
                Some(first) if first != text => self.error(
                    format!("text id `{}` already marks different text; an id may only repeat the same literal", id.value),
                    id.span,
                ),
                Some(_) => {}
                None => {
                    self.text_ids.insert(id.value.clone(), text.to_owned());
                }
            },
            None if self.require_text_ids => {
                self.error("translatable text requires a stable `@id(\"...\")` before the literal", span);
            }
            None => {}
        }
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
            let value = self.lower_expression(read);
            let ty = self.expression_type(value).clone();
            if ty == ScriptType::Never {
                continue;
            }
            if !is_env_read(value) {
                self.error(format!("`#env.{path}` must read a variable and its stored fields; calls and computed properties are not allowed"), span);
            } else if !is_text_scalar(&ty) {
                self.error(format!("`#env.{path}` has type {ty:?}; text can show only String, Int, UInt, Float, Bool or an Optional of those"), span);
            }
            captures.push((self.arena.alloc_str(path) as &str, value));
        }
        self.texts.insert((span.start, span.end), TranslatableText {
            span,
            id: id.map(|id| id.value.clone()),
            id_span: id.map(|id| id.span),
            source: text.to_owned(),
            env_paths: template.env_paths().map(str::to_owned).collect(),
        });
        self.alloc_expression(
            HirExprKind::TextTemplate {
                source: self.arena.alloc_str(text),
                id: id.map(|id| &*self.arena.alloc_str(&id.value)),
                captures: self.arena.alloc_slice_copy(&captures),
            },
            ScriptType::TextTemplate,
            span,
        )
    }

    pub(super) fn lower_string(&mut self, text: &str, span: Span) -> &'hir HirExpr<'hir> {
        if text.len() > crate::limits::MAX_SOURCE_BYTES
            || text.match_indices("${").take(crate::limits::MAX_SYNTAX_NODES / 4 + 1).count() > crate::limits::MAX_SYNTAX_NODES / 4
        {
            self.error("string interpolation source/work budget exceeded", span);
            return self.alloc_expression(HirExprKind::Literal(HirLiteral::Unit), ScriptType::Never, span);
        }
        let mut remaining = text;
        let mut pieces = Vec::new();
        while let Some(start) = remaining.find("${") {
            if !self.charge_work(span) {
                return self.alloc_expression(HirExprKind::Literal(HirLiteral::Unit), ScriptType::Never, span);
            }
            pieces.push(self.alloc_expression(
                HirExprKind::Literal(HirLiteral::String(
                    self.arena.alloc_str(&remaining[..start]),
                )),
                ScriptType::String,
                span,
            ));
            let expression = &remaining[start + 2..];
            let Some(end) = crate::template::expression_end(expression) else {
                self.error("unterminated string interpolation", span);
                break;
            };
            match crate::parse::parse_interpolation(&expression[..end], span) {
                Ok(program) => match program.statements.as_slice() {
                    [Stmt::Expr(expression)] => {
                        let value = self.lower_expression(expression);
                        pieces.push(self.alloc_expression(
                            HirExprKind::Intrinsic {
                                operation: crate::intrinsics::Intrinsic::ValueToString,
                                argument: value,
                            },
                            ScriptType::String,
                            span,
                        ));
                    }
                    _ => self.error("string interpolation requires exactly one expression", span),
                },
                Err(errors) => {
                    for error in errors {
                        self.error(error.message, error.span);
                    }
                }
            }
            remaining = &expression[end + 1..];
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
}
