//! Pure HirakuScript string-literal analysis:
//! - `f"..."` / `f'...'` / `f"""..."""` `{...}` interpolation scanning and same-offset virtual source projection for completion/hover
//! - `TextTemplate` literal span discovery (without any knowledge of embedded markup syntax)

use std::collections::{BTreeMap, HashMap};

use hiraku_script::{
    BinaryOp, Expr, ExprKind, Stmt, TypeExpr, TypeExprKind,
    cst::{SyntaxToken, SyntaxTree},
    lex::{LiteralKind, TokenKind},
    span::Span,
};

use crate::completion::CompletionSymbol;

/// Opening/closing delimiter kind of a HirakuScript string literal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StringDelimiter {
    /// Standard `"..."` string literal (supports backslash escapes).
    Double,
    /// Single-quoted `'...'` string literal (supports backslash escapes; `"` unescaped).
    Single,
    /// Triple-quoted `"""..."""` raw multiline string literal (no backslash escapes).
    RawTriple,
}

/// Source span of a string literal that occupies a `TextTemplate` position in HirakuScript.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextTemplateSpan {
    /// Full string literal token span including delimiters.
    pub literal: Span,
    /// Inner raw text span between the opening and closing delimiters.
    pub content: Span,
    pub delimiter: StringDelimiter,
}

/// String interpolation form.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum InterpolationKind {
    /// `{expr}` or `{expr:spec}` inside an `f"..."` / `f'...'` / `f"""..."""` format string.
    Format,
}

/// Byte spans of a format-string `{...}` interpolation inside a HirakuScript
/// `f"..."` / `f'...'` / `f"""..."""` string literal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InterpolationSpan {
    pub kind: InterpolationKind,
    /// Start byte of `{` in document coordinates.
    pub open_start: usize,
    /// Start byte of the inner expression (`open_start + 1`).
    pub inner_start: usize,
    /// End byte of the inner expression (before `}` or before `:spec`).
    pub inner_end: usize,
    /// End byte after closing `}` if terminated, otherwise equal to `inner_end`.
    pub close_end: usize,
    pub terminated: bool,
}

/// Inspects a string literal token's delimiter kind and inner content span.
pub fn string_literal_parts(
    source: &str,
    span: Span,
    kind: LiteralKind,
) -> Option<(StringDelimiter, Span)> {
    let raw = source.get(span.start..span.end)?;
    match kind {
        LiteralKind::RawStr { terminated } => {
            if !raw.starts_with("\"\"\"") {
                return None;
            }
            let start = span.start + 3;
            let end = if terminated && raw.len() >= 6 && raw.ends_with("\"\"\"") {
                span.end - 3
            } else {
                span.end
            };
            Some((
                StringDelimiter::RawTriple,
                Span::new_with_end(start, end.max(start)),
            ))
        }
        LiteralKind::Str { terminated } => {
            let first = raw.as_bytes().first().copied()?;
            let delimiter = match first {
                b'"' => StringDelimiter::Double,
                b'\'' => StringDelimiter::Single,
                _ => return None,
            };
            let start = span.start + 1;
            let end = if terminated && raw.len() >= 2 && raw.as_bytes().last() == Some(&first) {
                span.end - 1
            } else {
                span.end
            };
            Some((delimiter, Span::new_with_end(start, end.max(start))))
        }
        _ => None,
    }
}

/// Scans top-level `{...}` interpolations inside an `f"..."`, `f'...'`, or `f"""..."""`
/// format string token.
///
/// Ordinary `"..."`, `'...'`, and `"""..."""` string literals are pure static literals in 0.5.0+
/// and always return an empty vector.
pub fn scan_string_interpolations(source: &str, literal_span: Span) -> Vec<InterpolationSpan> {
    let Some((content, raw)) = format_string_content(source, literal_span) else {
        return Vec::new();
    };
    let base = content.start;
    let slice = &source[content.range()];
    lenient_format_parts(slice, raw)
        .into_iter()
        .filter_map(|part| match part {
            LenientFormatPart::Expr {
                range,
                expr,
                terminated,
                ..
            } => Some(InterpolationSpan {
                kind: InterpolationKind::Format,
                open_start: base + range.start,
                inner_start: base + expr.start,
                inner_end: base + expr.end,
                close_end: base + range.end,
                terminated,
            }),
            // Auto-paired empty `{}` / `{ }` while typing inside `f"Hi {|}"`: expose the
            // interior slot for completion while keeping `{}` classified as `Error` for highlighting.
            LenientFormatPart::Error(range)
                if range.end >= range.start + 2
                    && slice.as_bytes().get(range.start) == Some(&b'{')
                    && slice.as_bytes().get(range.end - 1) == Some(&b'}')
                    && slice[range.start + 1..range.end - 1].trim().is_empty() =>
            {
                Some(InterpolationSpan {
                    kind: InterpolationKind::Format,
                    open_start: base + range.start,
                    inner_start: base + range.start + 1,
                    inner_end: base + range.end - 1,
                    close_end: base + range.end,
                    terminated: true,
                })
            }
            _ => None,
        })
        .collect()
}

/// Returns the content span (between the delimiters) and raw-ness of an `f"..."`, `f'...'`, or
/// `f"""..."""` format string token spanning `literal_span`, or `None` for other literals.
///
/// Unterminated tokens (still being typed) extend their content to the token end.
pub fn format_string_content(source: &str, literal_span: Span) -> Option<(Span, bool)> {
    let slice = source.get(literal_span.start..literal_span.end)?;
    if slice.starts_with("f\"\"\"") {
        let start = literal_span.start + 4;
        let end = if slice.len() >= 7 && slice.ends_with("\"\"\"") {
            literal_span.end - 3
        } else {
            literal_span.end
        };
        return Some((Span::new_with_end(start, end.max(start)), true));
    }
    let quote = match slice.as_bytes() {
        [b'f', q @ (b'"' | b'\''), ..] => *q,
        _ => return None,
    };
    let start = literal_span.start + 2;
    let content = &slice[2..];
    // Closed only when the final quote is not itself backslash-escaped.
    let closed = content.as_bytes().last() == Some(&quote) && {
        let body = &content.as_bytes()[..content.len() - 1];
        body.iter().rev().take_while(|&&b| b == b'\\').count() % 2 == 0
    };
    let end = if closed { literal_span.end - 1 } else { literal_span.end };
    Some((Span::new_with_end(start, end.max(start)), false))
}

/// A piece of format string content (all ranges relative to the content) produced by
/// [`lenient_format_parts`]. Unlike [`hiraku_script::lex::format_string_parts`] this never
/// fails: malformed regions become [`LenientFormatPart::Error`] and an unterminated `{` while
/// the user is typing becomes an unterminated [`LenientFormatPart::Expr`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LenientFormatPart {
    Text(std::ops::Range<usize>),
    Brace(std::ops::Range<usize>),
    Expr {
        range: std::ops::Range<usize>,
        expr: std::ops::Range<usize>,
        spec: Option<std::ops::Range<usize>>,
        terminated: bool,
    },
    Error(std::ops::Range<usize>),
}

pub(crate) fn lenient_format_parts(content: &str, raw: bool) -> Vec<LenientFormatPart> {
    let mut out = Vec::new();
    lenient_format_parts_into(content, 0, raw, &mut out, 0);
    out
}

fn lenient_format_parts_into(
    content: &str,
    base: usize,
    raw: bool,
    out: &mut Vec<LenientFormatPart>,
    depth: u8,
) {
    use hiraku_script::lex::{FormatPart, format_string_parts};
    if content.is_empty() {
        return;
    }
    let shift = |r: std::ops::Range<usize>| base + r.start..base + r.end;
    match format_string_parts(content, raw) {
        Ok(parts) => {
            for part in parts {
                out.push(match part {
                    FormatPart::Text(r) => LenientFormatPart::Text(shift(r)),
                    FormatPart::Brace { range, .. } => LenientFormatPart::Brace(shift(range)),
                    FormatPart::Expr { range, expr, spec } => LenientFormatPart::Expr {
                        range: shift(range),
                        expr: shift(expr),
                        spec: spec.map(shift),
                        terminated: true,
                    },
                });
            }
        }
        Err(error) => {
            let err_start = error.range.start.min(content.len());
            let err_end = error.range.end.clamp(err_start, content.len());
            if depth >= 16 || !content.is_char_boundary(err_start) {
                out.push(LenientFormatPart::Error(base..base + content.len()));
                return;
            }
            // Everything before the error is re-split on its own (it may itself still
            // contain a malformed region, which shrinks every round).
            lenient_format_parts_into(&content[..err_start], base, raw, out, depth + 1);
            let unterminated_open = content.as_bytes().get(err_start) == Some(&b'{')
                && err_end == content.len()
                && error.message.starts_with("unterminated");
            if unterminated_open {
                out.push(LenientFormatPart::Expr {
                    range: base + err_start..base + content.len(),
                    expr: base + err_start + 1..base + content.len(),
                    spec: None,
                    terminated: false,
                });
                return;
            }
            let err_end = err_end.max(err_start + 1).min(content.len());
            let mut resume = err_end;
            while resume < content.len() && !content.is_char_boundary(resume) {
                resume += 1;
            }
            out.push(LenientFormatPart::Error(base + err_start..base + resume));
            lenient_format_parts_into(&content[resume..], base + resume, raw, out, depth + 1);
        }
    }
}

/// Returns `(literal_span, interp_span)` if `byte_offset` lies inside an `f"..."` `{...}`
/// expression within a format string literal token of `tree`.
pub fn interpolation_at(
    tree: &SyntaxTree,
    byte_offset: usize,
) -> Option<(Span, InterpolationSpan)> {
    let source = tree.source.as_ref();
    let first = tree
        .tokens
        .partition_point(|token| token.span.end < byte_offset);
    for token in &tree.tokens[first..] {
        if token.span.start > byte_offset {
            break;
        }
        let TokenKind::Literal { kind, .. } = token.kind else {
            continue;
        };
        if !matches!(
            kind,
            LiteralKind::FormatStr { .. } | LiteralKind::RawFormatStr { .. }
        ) {
            continue;
        }
        for interp in scan_string_interpolations(source, token.span) {
            if byte_offset >= interp.inner_start && byte_offset <= interp.inner_end {
                return Some((token.span, interp));
            }
        }
    }
    None
}

/// Replaces the surrounding string literal outside `interp.inner_start..interp.inner_end`
/// with same-byte-length ASCII spaces (preserving newlines) so every byte offset inside the
/// interpolation expression matches the original document 1-to-1.
pub fn virtual_source_for_interpolation(
    source: &str,
    literal_span: Span,
    interp: InterpolationSpan,
) -> String {
    let mut bytes = source.as_bytes().to_vec();
    blank_preserving_newlines(&mut bytes[literal_span.start..interp.inner_start]);
    blank_preserving_newlines(&mut bytes[interp.inner_end..literal_span.end]);
    String::from_utf8(bytes).expect("blanking ASCII/UTF-8 bytes outside expression stays UTF-8")
}

/// Splices `expr` in place of `literal_span` so completion or hover can evaluate `expr` in the
/// exact enclosing lexical scope. Returns `(virtual_source, expr_end_offset)`.
pub fn virtual_source_for_expression_at(
    source: &str,
    literal_span: Span,
    expr: &str,
) -> (String, usize) {
    let mut out = String::with_capacity(source.len() + expr.len());
    out.push_str(&source[..literal_span.start]);
    out.push_str(expr);
    let expr_end = out.len();
    out.push_str(&source[literal_span.end..]);
    (out, expr_end)
}

fn blank_preserving_newlines(bytes: &mut [u8]) {
    for b in bytes.iter_mut() {
        if *b != b'\n' && *b != b'\r' {
            *b = b' ';
        }
    }
}

/// Extracts all string literals in `tree` that occupy a `TextTemplate` position.
///
/// Works on both cleanly parsed files (via AST + callable signatures) and unfinished files
/// mid-edit (via resilient token-level fallback for standalone lines, speaker colons, and calls).
/// Format strings (`f"..."` / `f"""..."""`) are excluded because they produce eager `String`
/// values rather than static `TextTemplate` literals; ordinary `"..."` strings (even those
/// containing literal `${...}`) are pure static literals and remain eligible.
pub fn extract_text_template_spans(
    tree: &SyntaxTree,
    symbols: &[CompletionSymbol],
) -> Vec<TextTemplateSpan> {
    let source = tree.source.as_ref();
    let template_params = collect_text_template_params(tree, symbols);

    let mut literal_lookup: HashMap<(usize, usize), TextTemplateSpan> = HashMap::new();
    for token in &tree.tokens {
        let TokenKind::Literal { kind, .. } = token.kind else {
            continue;
        };
        let Some((delimiter, content)) = string_literal_parts(source, token.span, kind) else {
            continue;
        };
        literal_lookup.insert(
            (token.span.start, token.span.end),
            TextTemplateSpan {
                literal: token.span,
                content,
                delimiter,
            },
        );
    }

    if literal_lookup.is_empty() {
        return Vec::new();
    }

    let mut found: BTreeMap<(usize, usize), TextTemplateSpan> = BTreeMap::new();

    if let Some(program) = &tree.ast {
        let mut collector = TemplateCollector {
            params: &template_params,
            literals: &literal_lookup,
            found: &mut found,
            with_context_shadowed: has_hoisted_with_context(&program.statements),
        };
        collector.statements(
            &program.statements,
            &TextPosition::Statement,
            &TextPosition::Value,
        );
    } else {
        // On valid input the AST knows whether a branch tail is consumed.
        // The token fallback only sees a quoted string between braces.
        collect_from_tokens(tree, &template_params, &literal_lookup, &mut found);
    }

    found.into_values().collect()
}

/// Maps callable names (e.g. `"say"`, `"narrate"`, `"text"`, `"option"`, `"choice"`)
/// to their `CallShapeSignature`s and `TextTemplate` formal parameter expectations, plus
/// token-level positional/named lookup sets for incomplete documents.
#[derive(Default)]
struct TemplateParamTable {
    shapes: HashMap<String, Vec<(hiraku_script::CallShapeSignature, HashMap<usize, TextPosition>)>>,
    positional: HashMap<String, HashMap<usize, TextPosition>>,
    named: HashMap<String, HashMap<String, TextPosition>>,
}

fn strip_leading_param_attributes(mut s: &str) -> &str {
    loop {
        s = s.trim_start();
        let Some(after_at) = s.strip_prefix("@:") else {
            return s;
        };
        let ident_len = after_at
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(after_at.len());
        if ident_len == 0 {
            return s;
        }
        let rest = &after_at[ident_len..];
        if rest.starts_with('(') {
            if let Some(close) = find_matching_paren(rest, 0) {
                s = &rest[close + 1..];
                continue;
            }
            return s;
        }
        s = rest;
    }
}

fn split_type_and_default(raw: &str) -> (&str, bool) {
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut brace = 0usize;
    let mut angle = 0usize;
    let bytes = raw.as_bytes();
    for (idx, ch) in raw.char_indices() {
        match ch {
            '(' => paren += 1,
            ')' => paren = paren.saturating_sub(1),
            '[' => bracket += 1,
            ']' => bracket = bracket.saturating_sub(1),
            '{' => brace += 1,
            '}' => brace = brace.saturating_sub(1),
            '<' => angle += 1,
            '>' => {
                if idx > 0 && bytes[idx - 1] == b'-' {
                    continue;
                }
                angle = angle.saturating_sub(1);
            }
            '=' if paren == 0 && bracket == 0 && brace == 0 && angle == 0 => {
                let prev = idx.checked_sub(1).map(|p| bytes[p]);
                let next = bytes.get(idx + 1).copied();
                if matches!(prev, Some(b'=' | b'!' | b'<' | b'>')) || next == Some(b'=') {
                    continue;
                }
                return (raw[..idx].trim(), true);
            }
            _ => {}
        }
    }
    (raw.trim(), false)
}

fn type_str_accepts_callable(ty: &str) -> bool {
    let t = ty.trim().trim_end_matches('?');
    t == "Function" || t == "Any" || t.starts_with("Fn(") || t.contains("->")
}

impl TemplateParamTable {
    fn insert_from_signature(&mut self, name: &str, signature: &str) {
        let Some(open) = signature.find('(') else {
            return;
        };
        let Some(close) = find_matching_paren(signature, open) else {
            return;
        };
        let params_str = &signature[open + 1..close];
        let mut positional_idx = 0usize;
        let mut call_params = Vec::new();
        let mut template_indices = HashMap::new();
        let mut is_variadic = false;
        let mut variadic_accepts_callable = false;

        for param in split_top_level_commas(params_str) {
            let cleaned = strip_leading_param_attributes(param).trim();
            if cleaned.is_empty() {
                continue;
            }
            if cleaned == "self" || cleaned.starts_with("self:") {
                continue;
            }
            if let Some(var_rest) = cleaned.strip_prefix("...") {
                is_variadic = true;
                variadic_accepts_callable = type_str_accepts_callable(var_rest);
                continue;
            }
            let (param_name, raw_ty) = match cleaned.split_once(':') {
                Some((n, t))
                    if !n.trim().is_empty()
                        && n.trim()
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '_') =>
                {
                    (Some(n.trim()), t.trim())
                }
                _ => (None, cleaned),
            };
            let (ty_str, has_default) = split_type_and_default(raw_ty);
            let is_optional = ty_str.trim().ends_with('?');
            let omission = if has_default {
                hiraku_script::ParameterOmission::DefaultConst(hiraku_script::ConstValue::Unit)
            } else if is_optional {
                hiraku_script::ParameterOmission::ImplicitNone
            } else {
                hiraku_script::ParameterOmission::Required
            };
            call_params.push(hiraku_script::CallParamSpec {
                label: param_name.map(str::to_owned),
                omission,
                accepts_trailing_callable: type_str_accepts_callable(ty_str),
            });
            let pos = text_position_from_type_str(ty_str);
            if pos.contains_template() {
                template_indices.insert(positional_idx, pos.clone());
                self.positional
                    .entry(name.to_string())
                    .or_default()
                    .insert(positional_idx, pos.clone());
                if let Some(pname) = param_name {
                    self.named
                        .entry(name.to_string())
                        .or_default()
                        .insert(pname.to_string(), pos);
                }
            }
            positional_idx += 1;
        }
        if !template_indices.is_empty() {
            let shape = hiraku_script::CallShapeSignature {
                params: call_params,
                is_variadic,
                variadic_accepts_callable,
                allow_labels: true,
            };
            self.shapes
                .entry(name.to_string())
                .or_default()
                .push((shape, template_indices));
        }
    }

    fn arg_text_position(&self, callee: &str, index: usize, label: Option<&str>) -> TextPosition {
        if let Some(label) = label {
            return self
                .named
                .get(callee)
                .and_then(|names| names.get(label))
                .cloned()
                .unwrap_or(TextPosition::Value);
        }
        self.positional
            .get(callee)
            .and_then(|indices| indices.get(&index))
            .cloned()
            .unwrap_or(TextPosition::Value)
    }

    fn is_template_arg(&self, callee: &str, index: usize, label: Option<&str>) -> bool {
        matches!(
            self.arg_text_position(callee, index, label),
            TextPosition::Template
        )
    }

    fn resolve_bound_template_args(
        &self,
        callee: &str,
        arguments: &[hiraku_script::Argument],
        trailing_block: Option<&hiraku_script::Block>,
    ) -> Option<Vec<TextPosition>> {
        let candidates = self.shapes.get(callee)?;
        let (paren_args, trailing_syn) =
            hiraku_script::split_call_arguments(arguments, trailing_block);
        for (shape, template_indices) in candidates {
            if let Ok(bound) = hiraku_script::bind_call_shape(shape, paren_args, trailing_syn) {
                let mut positions = vec![TextPosition::Value; arguments.len()];
                for (src_idx, formal) in bound.source_to_param.iter().enumerate() {
                    if src_idx < positions.len()
                        && let Some(pos) = template_indices.get(&formal.0)
                    {
                        positions[src_idx] = pos.clone();
                    }
                }
                return Some(positions);
            }
        }
        None
    }
}

fn text_position_from_type_str(ty: &str) -> TextPosition {
    let trimmed = ty.trim();
    if !trimmed.contains("TextTemplate") {
        return TextPosition::Value;
    }
    let probe = format!("type __T = {trimmed}");
    let parsed = SyntaxTree::parse(probe.as_str());
    if parsed.errors.is_empty()
        && let Some(ast) = &parsed.ast
        && let Some(Stmt::TypeAlias { ty, .. }) = ast.statements.first()
    {
        return text_position_from_type_expr(ty);
    }
    let base = trimmed.trim_end_matches('?');
    if base == "TextTemplate"
        || base
            .split('|')
            .any(|part| part.trim().trim_end_matches('?') == "TextTemplate")
    {
        TextPosition::Template
    } else {
        TextPosition::Value
    }
}

fn text_position_from_type_expr(ty: &TypeExpr) -> TextPosition {
    match &ty.kind {
        TypeExprKind::Named(name) if name == "TextTemplate" => TextPosition::Template,
        TypeExprKind::Nullable(inner) => text_position_from_type_expr(inner),
        TypeExprKind::Applied { name, arguments }
            if name == "Optional" && arguments.len() == 1 =>
        {
            text_position_from_type_expr(&arguments[0])
        }
        TypeExprKind::Union(parts) => {
            let mut tuple_candidate = None;
            for part in parts {
                match text_position_from_type_expr(part) {
                    TextPosition::Template => return TextPosition::Template,
                    pos @ TextPosition::Tuple(_) if tuple_candidate.is_none() => {
                        tuple_candidate = Some(pos);
                    }
                    _ => {}
                }
            }
            tuple_candidate.unwrap_or(TextPosition::Value)
        }
        TypeExprKind::Tuple(items) => {
            let elem_positions: Vec<TextPosition> =
                items.iter().map(text_position_from_type_expr).collect();
            if elem_positions.iter().any(TextPosition::contains_template) {
                TextPosition::Tuple(elem_positions)
            } else {
                TextPosition::Value
            }
        }
        _ => TextPosition::Value,
    }
}

fn collect_text_template_params(
    tree: &SyntaxTree,
    symbols: &[CompletionSymbol],
) -> TemplateParamTable {
    let mut table = TemplateParamTable::default();

    // Seed from host/stdlib/project completion symbols (which carry full signatures).
    for sym in symbols {
        if sym.detail.contains("TextTemplate") {
            table.insert_from_signature(&sym.name, &sym.detail);
            if let Some(short) = sym.name.rsplit('.').next()
                && short != sym.name
            {
                table.insert_from_signature(short, &sym.detail);
            }
        }
    }

    // Also include local `fn` and `extend` method declarations in the current file.
    if let Some(program) = &tree.ast {
        let mut register_fn = |fn_name: &str, parameters: &[hiraku_script::FunctionParameter]| {
            let mut idx = 0usize;
            let mut call_params = Vec::new();
            let mut template_indices = HashMap::new();
            for p in parameters {
                if p.name == "self" {
                    continue;
                }
                let is_opt = p
                    .ty
                    .as_ref()
                    .is_some_and(|t| matches!(t.kind, TypeExprKind::Nullable(_)));
                let accepts_callable = p.ty.as_ref().is_none_or(|t| {
                    matches!(
                        &t.kind,
                        TypeExprKind::Function { .. }
                            | TypeExprKind::Nullable(_)
                            | TypeExprKind::Union(_)
                    ) || matches!(&t.kind, TypeExprKind::Named(n) if matches!(n.as_str(), "Function" | "Any"))
                });
                let omission = if p.default.is_some() {
                    hiraku_script::ParameterOmission::DefaultConst(hiraku_script::ConstValue::Unit)
                } else if is_opt {
                    hiraku_script::ParameterOmission::ImplicitNone
                } else {
                    hiraku_script::ParameterOmission::Required
                };
                call_params.push(hiraku_script::CallParamSpec {
                    label: Some(p.name.clone()),
                    omission,
                    accepts_trailing_callable: accepts_callable,
                });
                if let Some(ty) = &p.ty {
                    let pos = text_position_from_type_expr(ty);
                    if pos.contains_template() {
                        template_indices.insert(idx, pos.clone());
                        table
                            .positional
                            .entry(fn_name.to_string())
                            .or_default()
                            .insert(idx, pos.clone());
                        table
                            .named
                            .entry(fn_name.to_string())
                            .or_default()
                            .insert(p.name.clone(), pos);
                    }
                }
                idx += 1;
            }
            if !template_indices.is_empty() {
                let shape = hiraku_script::CallShapeSignature {
                    params: call_params,
                    is_variadic: false,
                    variadic_accepts_callable: false,
                    allow_labels: true,
                };
                table
                    .shapes
                    .entry(fn_name.to_string())
                    .or_default()
                    .push((shape, template_indices));
            }
        };
        for stmt in &program.statements {
            match stmt {
                Stmt::Function {
                    name, parameters, ..
                } => register_fn(name, parameters),
                Stmt::Extend { methods, .. } => {
                    for m in methods {
                        if let Stmt::Function {
                            name, parameters, ..
                        } = m
                        {
                            register_fn(name, parameters);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    table
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum TextPosition {
    Statement,
    Value,
    Template,
    Tuple(Vec<TextPosition>),
}

impl TextPosition {
    fn value(template: bool) -> Self {
        if template { Self::Template } else { Self::Value }
    }

    fn as_value(&self) -> Self {
        match self {
            Self::Statement => Self::Value,
            other => other.clone(),
        }
    }

    fn contains_template(&self) -> bool {
        match self {
            Self::Template => true,
            Self::Tuple(items) => items.iter().any(Self::contains_template),
            Self::Statement | Self::Value => false,
        }
    }
}

fn has_hoisted_with_context(statements: &[Stmt]) -> bool {
    statements.iter().any(|stmt| match stmt {
        Stmt::Function { name, .. } | Stmt::Global { name, .. } => name == "withContext",
        _ => false,
    })
}

struct TemplateCollector<'a> {
    params: &'a TemplateParamTable,
    literals: &'a HashMap<(usize, usize), TextTemplateSpan>,
    found: &'a mut BTreeMap<(usize, usize), TextTemplateSpan>,
    with_context_shadowed: bool,
}

impl TemplateCollector<'_> {
    fn statements(
        &mut self,
        statements: &[Stmt],
        tail: &TextPosition,
        return_position: &TextPosition,
    ) {
        use TextPosition::{Statement, Value};
        let saved_shadowed = self.with_context_shadowed;
        for (index, stmt) in statements.iter().enumerate() {
            match stmt {
                Stmt::Expr(expr) => {
                    let position = if index + 1 == statements.len() {
                        tail
                    } else {
                        &Statement
                    };
                    self.expr(expr, position, return_position);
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
                    let pos = type_annotation
                        .as_ref()
                        .map_or(Value, text_position_from_type_expr);
                    self.expr(value, &pos, return_position);
                    if name == "withContext" {
                        self.with_context_shadowed = true;
                    }
                }
                Stmt::Global {
                    name, value: None, ..
                } => {
                    if name == "withContext" {
                        self.with_context_shadowed = true;
                    }
                }
                Stmt::LetTuple {
                    pattern,
                    type_annotation,
                    value,
                    ..
                } => {
                    let pos = type_annotation
                        .as_ref()
                        .map_or(Value, text_position_from_type_expr);
                    self.expr(value, &pos, return_position);
                    let mut binds_with_context = false;
                    pattern.for_each_binding(|name, _, _| {
                        if name == "withContext" {
                            binds_with_context = true;
                        }
                    });
                    if binds_with_context {
                        self.with_context_shadowed = true;
                    }
                }
                Stmt::LetDestructure { names, value, .. } => {
                    self.expr(value, &Value, return_position);
                    if names.iter().any(|(name, _)| name == "withContext") {
                        self.with_context_shadowed = true;
                    }
                }
                Stmt::Assign { target, value, .. } => {
                    self.expr(target, &Value, return_position);
                    self.expr(value, &Value, return_position);
                }
                Stmt::Return {
                    value: Some(value), ..
                } => {
                    self.expr(value, &return_position.as_value(), return_position);
                }
                Stmt::While {
                    condition, body, ..
                } => {
                    self.expr(condition, &Value, return_position);
                    self.statements(&body.statements, &Statement, return_position);
                }
                Stmt::WhileLet { clauses, body, .. } => {
                    let prev = self.with_context_shadowed;
                    for clause in clauses {
                        match clause {
                            hiraku_script::IfLetClause::Let { pattern, value, .. } => {
                                self.expr(value, &Value, return_position);
                                let mut binds_with_context = false;
                                pattern.for_each_binding(|name, _, _| {
                                    if name == "withContext" {
                                        binds_with_context = true;
                                    }
                                });
                                if binds_with_context {
                                    self.with_context_shadowed = true;
                                }
                            }
                            hiraku_script::IfLetClause::Condition(cond) => {
                                self.expr(cond, &Value, return_position);
                            }
                        }
                    }
                    self.statements(&body.statements, &Statement, return_position);
                    self.with_context_shadowed = prev;
                }
                Stmt::Function {
                    context_parameters,
                    parameters,
                    return_type,
                    body,
                    ..
                } => {
                    let ret_pos = return_type
                        .as_ref()
                        .map_or(Value, text_position_from_type_expr);
                    let fn_tail = match return_type.as_ref().map(|ty| &ty.kind) {
                        None | Some(TypeExprKind::Unit) => Statement,
                        Some(TypeExprKind::Named(name)) if name == "Unit" || name == "Never" => {
                            Statement
                        }
                        _ => ret_pos.clone(),
                    };
                    let prev = self.with_context_shadowed;
                    if context_parameters
                        .iter()
                        .chain(parameters.iter())
                        .any(|p| p.name == "withContext")
                    {
                        self.with_context_shadowed = true;
                    }
                    self.statements(&body.statements, &fn_tail, &ret_pos);
                    self.with_context_shadowed = prev;
                }
                Stmt::Property {
                    ty, getter, setter, ..
                } => {
                    let prop_pos = text_position_from_type_expr(ty);
                    self.statements(&getter.statements, &prop_pos, &prop_pos);
                    if let Some((param_name, setter_body)) = setter {
                        let prev = self.with_context_shadowed;
                        if param_name == "withContext" {
                            self.with_context_shadowed = true;
                        }
                        self.statements(&setter_body.statements, &Statement, &Value);
                        self.with_context_shadowed = prev;
                    }
                }
                Stmt::Extend { methods, .. } => self.statements(methods, &Statement, &Value),
                _ => {}
            }
        }
        self.with_context_shadowed = saved_shadowed;
    }

    fn expr(&mut self, expr: &Expr, position: &TextPosition, return_position: &TextPosition) {
        use TextPosition::{Statement, Template, Value};
        match &expr.kind {
            ExprKind::String { .. } if matches!(position, Statement | Template) => {
                record_literal(expr.span, self.literals, self.found);
            }
            ExprKind::If {
                condition,
                then_block,
                else_block,
            } => {
                self.expr(condition, &Value, return_position);
                self.statements(&then_block.statements, position, return_position);
                if let Some(block) = else_block {
                    self.statements(&block.statements, position, return_position);
                }
            }
            ExprKind::IfLet {
                clauses,
                then_block,
                else_block,
            } => {
                let prev = self.with_context_shadowed;
                for clause in clauses {
                    match clause {
                        hiraku_script::IfLetClause::Let { pattern, value, .. } => {
                            self.expr(value, &Value, return_position);
                            let mut binds_with_context = false;
                            pattern.for_each_binding(|name, _, _| {
                                if name == "withContext" {
                                    binds_with_context = true;
                                }
                            });
                            if binds_with_context {
                                self.with_context_shadowed = true;
                            }
                        }
                        hiraku_script::IfLetClause::Condition(cond) => {
                            self.expr(cond, &Value, return_position);
                        }
                    }
                }
                self.statements(&then_block.statements, position, return_position);
                self.with_context_shadowed = prev;
                if let Some(block) = else_block {
                    self.statements(&block.statements, position, return_position);
                }
            }
            ExprKind::Binary { left, op, right } => {
                let operand = TextPosition::value(*op == BinaryOp::Colon);
                self.expr(left, &operand, return_position);
                self.expr(right, &operand, return_position);
            }
            ExprKind::Call {
                callee,
                type_arguments,
                arguments,
                trailing_block,
            } => {
                if !self.with_context_shadowed
                    && type_arguments.is_empty()
                    && matches!(&callee.kind, ExprKind::Ident(n) if n == "withContext")
                    && let Some(block) = trailing_block
                {
                    for arg in arguments {
                        self.expr(&arg.value, &Value, return_position);
                    }
                    self.statements(&block.statements, position, return_position);
                    return;
                }
                self.expr(callee, &Value, return_position);
                let name = extract_callee_name(callee);
                let bound_positions = name.as_deref().and_then(|callee_name| {
                    self.params.resolve_bound_template_args(
                        callee_name,
                        arguments,
                        trailing_block.as_ref(),
                    )
                });
                for (index, arg) in arguments.iter().enumerate() {
                    let arg_pos = if let Some(positions) = &bound_positions {
                        positions.get(index).cloned().unwrap_or(Value)
                    } else {
                        name.as_deref()
                            .map(|name| {
                                self.params
                                    .arg_text_position(name, index, arg.label.as_deref())
                            })
                            .unwrap_or(Value)
                    };
                    self.expr(&arg.value, &arg_pos, return_position);
                }
                if let Some(block) = trailing_block {
                    self.statements(&block.statements, &Statement, &Value);
                }
            }
            ExprKind::UnaryMinus(value)
            | ExprKind::Not(value)
            | ExprKind::NonNull(value)
            | ExprKind::Cast { value, .. }
            | ExprKind::Member { object: value, .. }
            | ExprKind::SafeMember { object: value, .. }
            | ExprKind::TupleIndex { object: value, .. } => {
                self.expr(value, &Value, return_position);
            }
            ExprKind::Elvis { value, fallback } => {
                let operand = position.as_value();
                self.expr(value, &operand, return_position);
                self.expr(fallback, &operand, return_position);
            }
            ExprKind::Tuple(items) => {
                if let TextPosition::Tuple(expected_items) = position {
                    for (idx, item) in items.iter().enumerate() {
                        let elem_pos = expected_items.get(idx).unwrap_or(&Value);
                        self.expr(item, elem_pos, return_position);
                    }
                } else {
                    for item in items {
                        self.expr(item, &Value, return_position);
                    }
                }
            }
            ExprKind::List(items) => {
                for item in items {
                    self.expr(item, &Value, return_position);
                }
            }
            ExprKind::StructLiteral(fields) | ExprKind::TypedStructLiteral { fields, .. } => {
                for field in fields {
                    self.expr(&field.value, &Value, return_position);
                }
            }
            ExprKind::Lambda {
                parameters, body, ..
            } => {
                let prev = self.with_context_shadowed;
                if parameters.iter().any(|p| p.name == "withContext") {
                    self.with_context_shadowed = true;
                }
                self.statements(&body.statements, &Statement, &Value);
                self.with_context_shadowed = prev;
            }
            ExprKind::Block(body) => {
                self.statements(&body.statements, &Statement, &Value);
            }
            ExprKind::When { value, arms } => {
                self.expr(value, &Value, return_position);
                for arm in arms {
                    let prev = self.with_context_shadowed;
                    let mut binds_with_context = false;
                    arm.for_each_binding(|name, _, _| {
                        if name == "withContext" {
                            binds_with_context = true;
                        }
                    });
                    if binds_with_context {
                        self.with_context_shadowed = true;
                    }
                    if let Some(guard) = &arm.guard {
                        self.expr(guard, &Value, return_position);
                    }
                    self.statements(&arm.body.statements, position, return_position);
                    self.with_context_shadowed = prev;
                }
            }
            _ => {}
        }
    }
}

fn extract_callee_name(callee: &Expr) -> Option<String> {
    match &callee.kind {
        ExprKind::Ident(name) => Some(name.clone()),
        ExprKind::Member { name, .. } => Some(name.clone()),
        _ => None,
    }
}

fn record_literal(
    span: Span,
    literals: &HashMap<(usize, usize), TextTemplateSpan>,
    found: &mut BTreeMap<(usize, usize), TextTemplateSpan>,
) {
    if let Some(&tts) = literals.get(&(span.start, span.end)) {
        found.insert((span.start, span.end), tts);
    }
}

/// Token-level supplement so mid-typing unclosed strings (when `tree.program` is `None` or
/// partially errored) still receive `TextTemplate` classification without flickering.
fn collect_from_tokens(
    tree: &SyntaxTree,
    params: &TemplateParamTable,
    literals: &HashMap<(usize, usize), TextTemplateSpan>,
    found: &mut BTreeMap<(usize, usize), TextTemplateSpan>,
) {
    let source = tree.source.as_ref();
    let non_trivia: Vec<&SyntaxToken> = tree
        .tokens
        .iter()
        .filter(|t| {
            !matches!(
                t.kind,
                TokenKind::Whitespace | TokenKind::LineComment { .. } | TokenKind::BlockComment { .. }
            )
        })
        .collect();

    for (idx, tok) in non_trivia.iter().enumerate() {
        let TokenKind::Literal { kind, .. } = tok.kind else {
            continue;
        };
        if !matches!(kind, LiteralKind::Str { .. } | LiteralKind::RawStr { .. }) {
            continue;
        }
        if found.contains_key(&(tok.span.start, tok.span.end)) {
            continue;
        }
        let Some(&tts) = literals.get(&(tok.span.start, tok.span.end)) else {
            continue;
        };

        let prev = idx.checked_sub(1).map(|i| non_trivia[i]);
        let next = non_trivia.get(idx + 1).copied();

        // 1. Standalone dialogue statement (`"..."` at start of file/line/block/semicolon,
        //    followed by newline/semicolon/`}`/EOF or `:` speaker colon).
        let starts_stmt = prev.is_none()
            || matches!(
                prev.map(|p| p.kind),
                Some(TokenKind::NewLine | TokenKind::Semi | TokenKind::OpenBrace)
            );
        let ends_stmt_or_colon = next.is_none()
            || matches!(
                next.map(|n| n.kind),
                Some(
                    TokenKind::NewLine
                        | TokenKind::Semi
                        | TokenKind::CloseBrace
                        | TokenKind::Colon
                        | TokenKind::Eof
                )
            );
        if starts_stmt && ends_stmt_or_colon {
            found.insert((tok.span.start, tok.span.end), tts);
            continue;
        }

        // 2. Speaker colon dialogue RHS (`alice: "..."` or `"Alice": "..."`).
        //    Distinguish from record/struct field (`name: "..."`) by checking we are not inside `{ ... }`
        //    preceded by `.{` or `Struct.{`.
        if matches!(prev.map(|p| p.kind), Some(TokenKind::Colon))
            && idx >= 2
            && !is_inside_record_literal(&non_trivia, idx - 1)
        {
            let before_colon = non_trivia[idx - 2];
            let before_prev = idx.checked_sub(3).map(|i| non_trivia[i]);
            let colon_starts_stmt = before_prev.is_none()
                || matches!(
                    before_prev.map(|p| p.kind),
                    Some(TokenKind::NewLine | TokenKind::Semi | TokenKind::OpenBrace)
                );
            if colon_starts_stmt
                && matches!(
                    before_colon.kind,
                    TokenKind::Ident
                        | TokenKind::Literal {
                            kind: LiteralKind::Str { .. } | LiteralKind::RawStr { .. },
                            ..
                        }
                )
            {
                found.insert((tok.span.start, tok.span.end), tts);
                continue;
            }
        }

        // 3. Call argument of a known `TextTemplate`-taking callee (e.g. `say("a", "#ru`, `text("#env.`).
        if let Some((callee, arg_index, label)) = enclosing_call_arg(source, &non_trivia, idx)
            && params.is_template_arg(&callee, arg_index, label.as_deref())
        {
            found.insert((tok.span.start, tok.span.end), tts);
        }
    }
}

fn is_inside_record_literal(non_trivia: &[&SyntaxToken], pos: usize) -> bool {
    let mut brace_depth = 0usize;
    let mut i = pos;
    while i > 0 {
        i -= 1;
        match non_trivia[i].kind {
            TokenKind::CloseBrace => brace_depth += 1,
            TokenKind::OpenBrace => {
                if brace_depth == 0 {
                    // Record literal is `.{` or `Type.{`.
                    return i > 0 && non_trivia[i - 1].kind == TokenKind::Dot;
                }
                brace_depth -= 1;
            }
            _ => {}
        }
    }
    false
}

fn enclosing_call_arg(
    source: &str,
    non_trivia: &[&SyntaxToken],
    tok_idx: usize,
) -> Option<(String, usize, Option<String>)> {
    let mut label = None;
    let mut scan = tok_idx;
    if scan >= 2
        && non_trivia[scan - 1].kind == TokenKind::Colon
        && non_trivia[scan - 2].kind == TokenKind::Ident
    {
        label = Some(source[non_trivia[scan - 2].span.start..non_trivia[scan - 2].span.end].to_string());
        scan -= 2;
    }

    let mut paren_depth = 0usize;
    let mut brace_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut arg_index = 0usize;
    let mut i = scan;
    while i > 0 {
        i -= 1;
        match non_trivia[i].kind {
            TokenKind::CloseParen => paren_depth += 1,
            TokenKind::OpenParen => {
                if paren_depth == 0 && brace_depth == 0 && bracket_depth == 0 {
                    if i > 0 && non_trivia[i - 1].kind == TokenKind::Ident {
                        let callee_span = non_trivia[i - 1].span;
                        let callee = source[callee_span.start..callee_span.end].to_string();
                        return Some((callee, arg_index, label));
                    }
                    return None;
                }
                paren_depth = paren_depth.saturating_sub(1);
            }
            TokenKind::CloseBrace => brace_depth += 1,
            TokenKind::OpenBrace => {
                if brace_depth == 0 {
                    return None;
                }
                brace_depth -= 1;
            }
            TokenKind::CloseBracket => bracket_depth += 1,
            TokenKind::OpenBracket => {
                if bracket_depth == 0 {
                    return None;
                }
                bracket_depth -= 1;
            }
            TokenKind::Comma if paren_depth == 0 && brace_depth == 0 && bracket_depth == 0 => {
                arg_index += 1;
            }
            _ => {}
        }
    }
    None
}

fn find_matching_paren(s: &str, open_idx: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (rel, ch) in s[open_idx..].char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(open_idx + rel);
                }
            }
            _ => {}
        }
    }
    None
}

fn split_top_level_commas(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (idx, ch) in s.char_indices() {
        match ch {
            '(' | '[' | '{' | '<' => depth += 1,
            ')' | ']' | '}' | '>' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(&s[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    parts.push(&s[start..]);
    parts
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::completion::CompletionKind;

    #[test]
    fn scans_only_format_string_interpolations_and_treats_ordinary_strings_as_static() {
        let ordinary = r#"let a = "Hi ${player.name} and ${foo("x")}!"
let b = 'Count: ${n + 1}'
let c = """Raw ${x.y}"""
let d = "Unclosed ${pla""#;
        let ordinary_tree = SyntaxTree::parse(ordinary);
        let ordinary_interps: Vec<InterpolationSpan> = ordinary_tree
            .tokens
            .iter()
            .filter_map(|t| match t.kind {
                TokenKind::Literal {
                    kind: LiteralKind::Str { .. } | LiteralKind::RawStr { .. },
                    ..
                } => Some(scan_string_interpolations(ordinary, t.span)),
                _ => None,
            })
            .flatten()
            .collect();
        assert!(
            ordinary_interps.is_empty(),
            "ordinary strings must never scan legacy ${{...}} interpolations: {ordinary_interps:?}"
        );

        let formatted = r#"let a = f"Hi {player.name} and {foo("x")}!"
let b = f'Count: {n + 1}'
let c = f"""Raw {x.y}"""
let d = f"Unclosed {pla"#;
        let formatted_tree = SyntaxTree::parse(formatted);
        let all: Vec<(String, bool)> = formatted_tree
            .tokens
            .iter()
            .filter_map(|t| match t.kind {
                TokenKind::Literal {
                    kind: LiteralKind::FormatStr { .. } | LiteralKind::RawFormatStr { .. },
                    ..
                } => Some(scan_string_interpolations(formatted, t.span)),
                _ => None,
            })
            .flatten()
            .map(|i| (formatted[i.inner_start..i.inner_end].to_string(), i.terminated))
            .collect();
        assert_eq!(
            all,
            vec![
                ("player.name".into(), true),
                ("foo(\"x\")".into(), true),
                ("n + 1".into(), true),
                ("x.y".into(), true),
                ("pla".into(), false),
            ]
        );
    }

    #[test]
    fn identifies_text_template_spans_and_skips_plain_strings_and_interpolations() {
        let src = r#"let path = "bg/school"
let interp = f"Hello {name}"
"Standalone dialogue"
"Literal ${braces}"
alice: "Colon dialogue"
say("Alice", 'Single quoted #ruby("a")[b]')
option("Choose me") {
    narrate("Inner")
}
let cfg = .{ title: "not a template" }
"#;
        let tree = SyntaxTree::parse(src);
        let symbols = vec![
            CompletionSymbol {
                name: "say".into(),
                kind: CompletionKind::Function,
                detail: "fn say(speaker: TextTemplate, text: TextTemplate) -> Unit".into(),
                documentation: None,
            },
            CompletionSymbol {
                name: "option".into(),
                kind: CompletionKind::Function,
                detail: "fn option(label: TextTemplate) -> OptionBuilder".into(),
                documentation: None,
            },
            CompletionSymbol {
                name: "narrate".into(),
                kind: CompletionKind::Function,
                detail: "fn narrate(text: TextTemplate) -> Unit".into(),
                documentation: None,
            },
        ];
        let templates = extract_text_template_spans(&tree, &symbols);
        let contents: Vec<&str> = templates
            .iter()
            .map(|t| &src[t.content.start..t.content.end])
            .collect();
        assert_eq!(
            contents,
            vec![
                "Standalone dialogue",
                "Literal ${braces}",
                "Colon dialogue",
                "Alice",
                "Single quoted #ruby(\"a\")[b]",
                "Choose me",
                "Inner",
            ]
        );
    }

    #[test]
    fn if_tail_strings_follow_the_surrounding_text_context() {
        let src = r#"
fn narrate(text: TextTemplate) {}
fn label(flag: Bool) -> String { if flag { "plain" } else { "path" } }
fn message(flag: Bool) -> TextTemplate { if flag { "win" } else { "lose" } }
let path = if true { "a" } else { "b" }
let line: TextTemplate = if true { "hello" } else if false { "world" } else { "!" }
narrate(if true { "yes" } else { "no" })
if true { "standalone" } else { "dialogue" }
let computed = f'{if true { "abc" } else { "cd" }}'
"#;
        let tree = SyntaxTree::parse(src);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let spans = extract_text_template_spans(&tree, &[]);
        assert_eq!(
            spans.iter().map(|s| &src[s.content.range()]).collect::<Vec<_>>(),
            ["win", "lose", "hello", "world", "!", "yes", "no", "standalone", "dialogue"]
        );
    }

    #[test]
    fn if_scopes_support_completion_hover_and_navigation_inside_values_and_interpolation() {
        let mut service = crate::LanguageService::default();
        let src = r#"struct Player { name: String }
fn create() -> Player { .{ name: "Ada" } }
fn run(flag: Bool) {
    let selected = if flag { create() } else { create() }
    selected.name
    let msg = f'{if flag { let local = create(); local.name } else { selected.name }}'
    return if flag { let inside = create(); inside.name } else { selected.name }
}"#;
        let path = "demo.hks";
        service.open_or_update(path, crate::DocumentKind::Hks, src);
        for name in ["selected", "local", "inside"] {
            let receiver = src.find(&format!("{name}.name")).unwrap();
            let field = receiver + name.len() + 1;
            assert!(service.complete(path, field + 2).iter().any(|item| item.label == "name"), "{name}");
            assert!(service.hover(path, field + 1).unwrap().signature.contains("name: String"));
            let decl = service.goto_definition(path, receiver + 1).unwrap();
            assert_eq!(decl.span.start, src.find(&format!("let {name}")).unwrap() + 4);
            assert_eq!(&src[decl.span.range()], name);
            assert!(service.find_references(path, decl.span.start + 1)
                .iter().any(|reference| reference.span.start == receiver));
        }
    }

    #[test]
    fn navigation_separates_shadowed_bindings_in_sibling_branches() {
        let mut service = crate::LanguageService::default();
        let path = "shadow.hks";
        for expr in [
            "if flag { let n = 1; n } else { let n = 2; n }",
            "f'{if flag { let n = 1; n } else { let n = 2; n }}'",
        ] {
            let src = format!("let n = 0\nlet result = {expr}\nlet copy = n");
            service.open_or_update(path, crate::DocumentKind::Hks, src.as_str());
            for (declaration, usage) in [("n = 1", "1; n"), ("n = 2", "2; n"), ("n = 0", "copy = n")] {
                let start = src.find(declaration).unwrap();
                let use_at = src.find(usage).unwrap() + usage.len() - 1;
                let target = service.goto_definition(path, use_at).unwrap();
                assert_eq!(target.span.start, start);
                let refs = service.find_references(path, start);
                assert_eq!(refs.iter().map(|r| r.span.start).collect::<Vec<_>>(), [use_at]);
            }
        }
    }

    #[test]
    fn completes_unfinished_members_of_conditional_results() {
        let mut service = crate::LanguageService::default();
        let header = r#"struct Player { name: String }
fn make() -> Player { .{ name: "Ada" } }
let left = make()
let right = make()
"#;
        for body in [
            "let p = if true { left } else { right }\np.",
            "(if true { make() } else if false { left } else { right }).",
            "let s = f'{(if true { left } else { right }).}'",
        ] {
            let source = format!("{header}{body}");
            let cursor = source.rfind('.').unwrap() + 1;
            service.open_or_update("test.hks", crate::DocumentKind::Hks, source.as_str());
            let items = service.complete("test.hks", cursor);
            assert!(items.iter().any(|item| item.label == "name"), "{body}: {items:?}");
        }
    }

    #[test]
    fn supports_completion_and_hover_inside_string_interpolation_and_synthetic_env_paths() {
        let mut service = crate::LanguageService::default();
        let src = r#"struct Player {
    name: String,
    hp: Int,
}
fn demo(player: Player) {
    let score = 42
    let msg = f"Hi {player.na} ({sco})"
    "Status #env.player.hp"
}
"#;
        service.open_or_update("demo.hks", crate::DocumentKind::Hks, src);

        // 1. Member completion inside `{player.na}`
        let na_cursor = src.find("player.na}").unwrap() + "player.na".len();
        let member_items = service.complete("demo.hks", na_cursor);
        assert!(
            member_items.iter().any(|item| item.label == "name"),
            "expected `name` inside {{player.na}}, got: {member_items:?}"
        );

        // 2. Local variable completion inside `{sco}`
        let sco_cursor = src.find("sco}").unwrap() + "sco".len();
        let local_items = service.complete("demo.hks", sco_cursor);
        assert!(
            local_items.iter().any(|item| item.label == "score"),
            "expected `score` inside {{sco}}, got: {local_items:?}"
        );

        // 3. Hover inside `{player.na}` (on `player`)
        let player_offset = src.find("{player.na}").unwrap() + 2;
        let hover = service
            .hover("demo.hks", player_offset)
            .expect("hover on `player` inside interpolation");
        assert!(
            hover.signature.contains("Player"),
            "unexpected hover: {hover:?}"
        );

        // 4. Generic `complete_expression_at` & `hover_expression_at` at TextTemplate literal
        let templates = service.text_template_spans("demo.hks").to_vec();
        assert_eq!(templates.len(), 1);
        let tpl = templates[0];
        let env_fields = service.complete_expression_at("demo.hks", tpl.literal, "player.");
        assert!(
            env_fields.iter().any(|i| i.label == "name")
                && env_fields.iter().any(|i| i.label == "hp"),
            "expected Player fields from complete_expression_at: {env_fields:?}"
        );
        let env_hover = service
            .hover_expression_at("demo.hks", tpl.literal, "player.hp")
            .expect("hover on synthetic player.hp");
        assert!(
            env_hover.signature.contains("Int"),
            "unexpected env hover: {env_hover:?}"
        );
    }

    #[test]
    fn format_string_interpolations_scan_leniently_and_skip_escapes_and_specs() {
        let src = "f\"a {x} {{b}} {y ?: 1:>4} {.{ k: 1 }} $z\"";
        let spans = scan_string_interpolations(src, Span::new_with_end(0, src.len()));
        let inner: Vec<&str> = spans.iter().map(|i| &src[i.inner_start..i.inner_end]).collect();
        assert_eq!(inner, ["x", "y ?: 1", ".{ k: 1 }"]);
        assert!(spans.iter().all(|i| i.kind == InterpolationKind::Format && i.terminated));
        assert_eq!(&src[spans[1].open_start..spans[1].close_end], "{y ?: 1:>4}");

        let raw = "f\"\"\"\n  Slot {slot:02}\n\"\"\"";
        let raw_spans = scan_string_interpolations(raw, Span::new_with_end(0, raw.len()));
        assert_eq!(raw_spans.len(), 1);
        assert_eq!(&raw[raw_spans[0].inner_start..raw_spans[0].inner_end], "slot");

        // Mid-typing: unterminated token and unterminated `{`.
        let typing = "f\"Hi {pla";
        let typing_spans = scan_string_interpolations(typing, Span::new_with_end(0, typing.len()));
        assert_eq!(typing_spans.len(), 1);
        assert!(!typing_spans[0].terminated);
        assert_eq!(&typing[typing_spans[0].inner_start..typing_spans[0].inner_end], "pla");

        // A stray `}` before a valid interpolation does not hide the interpolation.
        let stray = "f\"oops } then {ok}\"";
        let stray_spans = scan_string_interpolations(stray, Span::new_with_end(0, stray.len()));
        assert_eq!(stray_spans.len(), 1);
        assert_eq!(&stray[stray_spans[0].inner_start..stray_spans[0].inner_end], "ok");
    }

    #[test]
    fn format_strings_support_completion_hover_navigation_references_and_smart_casts() {
        let mut service = crate::LanguageService::default();
        let path = "fmt.hks";
        let src = r#"struct Player { name: String, hp: Int }
struct Sword { attack: Int }
fn demo(player: Player, gear: Any) -> String {
    let score = 42
    let line = f"Hi {player.name} ({score:04}) {{ok}}"
    if gear is Sword {
        return f"atk={gear.attack}"
    }
    line
}
"#;
        let snap = service.open_or_update(path, crate::DocumentKind::Hks, src);
        assert!(snap.diagnostics.is_empty(), "{:?}", snap.diagnostics);
        assert!(
            !snap.text_templates.iter().any(|t| src[t.literal.range()].starts_with('f')),
            "format strings are never TextTemplates"
        );

        // Hover inside `{player.name}`.
        let player_off = src.find("{player.name}").unwrap() + 2;
        let hover = service.hover(path, player_off).expect("hover on player in f-string");
        assert!(hover.signature.contains("Player"), "{hover:?}");
        let name_off = src.find("player.name}").unwrap() + "player.".len() + 1;
        let name_hover = service.hover(path, name_off).expect("hover on .name in f-string");
        assert_eq!(name_hover.signature, "Player.name: String");

        // Go to definition + references on `score` used inside `{score:04}`.
        let score_use = src.find("{score:04}").unwrap() + 1;
        let def = service.goto_definition(path, score_use + 1).expect("goto score");
        assert_eq!(def.span.start, src.find("let score").unwrap() + 4);
        let refs = service.find_references(path, def.span.start + 1);
        assert!(refs.iter().any(|r| r.span.start == score_use), "{refs:?}");

        // Smart cast inside an f-string interpolation.
        let attack_off = src.find("gear.attack").unwrap() + "gear.".len() + 1;
        let attack_hover = service.hover(path, attack_off).expect("smart-cast hover in f-string");
        assert_eq!(attack_hover.signature, "Sword.attack: Int");

        // Member completion inside `{player.}` and `{player.h|}`.
        for (body, cursor_after) in [
            ("let a = f\"{player.h}\"", "player.h"),
            ("let a = f\"{player.}\"", "player."),
            ("let a = f\"x {player.h", "player.h"),
        ] {
            let doc = format!("struct Player {{ name: String, hp: Int }}\nfn d(player: Player) {{\n    {body}\n}}\n");
            service.open_or_update("comp.hks", crate::DocumentKind::Hks, doc.as_str());
            let cursor = doc.find(cursor_after).unwrap() + cursor_after.len();
            let items = service.complete("comp.hks", cursor);
            assert!(items.iter().any(|i| i.label == "hp"), "{body}: {items:?}");
        }

        // Auto-paired empty `{|}` offers in-scope variables, while plain text outside `{...}`
        // in an unclosed `f"plain ` returns zero code completions.
        let empty_braces = "fn d(score: Int) {\n    let a = f\"Hi {}\"\n}\n";
        service.open_or_update("empty_b.hks", crate::DocumentKind::Hks, empty_braces);
        let brace_cur = empty_braces.find("{}").unwrap() + 1;
        assert!(
            service
                .complete("empty_b.hks", brace_cur)
                .iter()
                .any(|i| i.label == "score"),
            "expected completions inside auto-paired f\"Hi {{|}}\""
        );

        let unclosed_text = "fn d(score: Int) {\n    let a = f\"Hi ";
        service.open_or_update("unclosed_f.hks", crate::DocumentKind::Hks, unclosed_text);
        assert!(
            service.complete("unclosed_f.hks", unclosed_text.len()).is_empty(),
            "plain text tail of unclosed f-string must not offer code completions"
        );
    }

    #[test]
    fn ordinary_dollar_and_braced_dollar_strings_remain_static_while_format_strings_interpolate() {
        let mut service = crate::LanguageService::default();
        let src = r#"struct Player { name: String }
fn demo(player: Player) {
    let score = 100
    let a = "Hi $player and ${player.name} price $100"
    let b = "Trigger $"
    let c = f"Hi {player.name}"
    "你好$a你好"
    "Literal ${player.name}"
}
"#;
        let snap = service.open_or_update("dollar.hks", crate::DocumentKind::Hks, src);

        // Bare `$player`, `$100`, `${player.name}` in ordinary strings stay plain `String` (no interpolation!).
        let dollar_pos = src.find("$player").unwrap();
        assert!(
            !snap.highlights.iter().any(|t| {
                t.span.start == dollar_pos && t.kind == crate::HighlightKind::StringInterpolation
            }),
            "bare $player must not highlight as interpolation"
        );
        let braced_pos = src.find("${player.name}").unwrap();
        assert!(
            !snap.highlights.iter().any(|t| {
                t.span.start == braced_pos && t.kind == crate::HighlightKind::StringInterpolation
            }),
            "legacy ${{player.name}} in ordinary string must not highlight as interpolation"
        );
        assert!(
            service.hover("dollar.hks", braced_pos + 3).is_none(),
            "legacy ${{player.name}} in ordinary string must not trigger code hover"
        );
        let price_pos = src.find("$100").unwrap();
        assert!(
            !snap.highlights.iter().any(|t| {
                t.span.start == price_pos && t.kind == crate::HighlightKind::StringInterpolation
            }),
            "$100 must not highlight as interpolation"
        );
        let bare_cursor = src.find("Trigger $\"").unwrap() + "Trigger $".len();
        assert!(
            service.complete("dollar.hks", bare_cursor).is_empty(),
            "bare `$` inside string literal must not trigger code completion"
        );
        assert!(
            service.hover("dollar.hks", dollar_pos + 2).is_none(),
            "bare `$player` inside string literal must not trigger code hover"
        );

        // Ordinary strings with `$a` or `${player.name}` are static literals, so they ARE `TextTemplate`s!
        let cjk = "\"你好$a你好\"";
        assert!(
            scan_string_interpolations(cjk, Span::new_with_end(0, cjk.len())).is_empty(),
            "bare $a in CJK string must remain literal text"
        );
        assert!(
            snap.text_templates
                .iter()
                .any(|t| &src[t.content.range()] == "你好$a你好"),
            "bare $a dialogue line must remain a valid TextTemplate"
        );
        assert!(
            snap.text_templates
                .iter()
                .any(|t| &src[t.content.range()] == "Literal ${player.name}"),
            "ordinary string containing ${{...}} must remain a valid TextTemplate"
        );

        // Format string `f"Hi {player.name}"` highlights and hovers properly.
        let fmt_pos = src.find("{player.name}\"").unwrap();
        assert!(snap.highlights.iter().any(|t| {
            t.span.start == fmt_pos
                && t.span.end == fmt_pos + 1
                && t.kind == crate::HighlightKind::StringInterpolation
        }));
        let hover = service
            .hover("dollar.hks", fmt_pos + 2)
            .expect("hover on {player.name} in format string");
        assert!(hover.signature.contains("Player"), "{hover:?}");
    }

    #[test]
    fn resolves_generic_return_type_call_chains_without_hardcoding() {
        let mut service = crate::LanguageService::default();
        let src = r#"struct Weapon {
    damage: Int,
}
struct Hero {
    name: String,
}
extend Hero {
    fn weapon(self) -> Weapon { Weapon.{ damage: 10 } }
}
fn makeHero() -> Hero { Hero.{ name: "Alice" } }
fn demo() {
    let h = makeHero()
    h.weapon().dam
}
"#;
        service.open_or_update("chain.hks", crate::DocumentKind::Hks, src);
        let cursor = src.find("h.weapon().dam").unwrap() + "h.weapon().dam".len();
        let items = service.complete("chain.hks", cursor);
        assert!(
            items.iter().any(|i| i.label == "damage"),
            "expected `damage` via return-type chain resolution, got: {items:?}"
        );
    }

    #[test]
    fn text_template_extraction_uses_bound_call_for_labeled_and_defaulted_parameters() {
        let src = r#"
fn banner(
    @:label("Tag") tag: String = "info",
    @:label("Title") title: TextTemplate = "Default",
    subtitle: String = "",
) {}

fn run() {
    banner(title: "Rich #env.hero")
    banner("customTag", subtitle: "plainSubtitleNotTemplate")
}
"#;
        let tree = SyntaxTree::parse(src);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let spans = extract_text_template_spans(&tree, &[]);
        let extracted: Vec<&str> = spans.iter().map(|s| &src[s.content.range()]).collect();
        assert_eq!(
            extracted,
            vec!["Rich #env.hero"],
            "labeled `title:` must be classified as TextTemplate while `subtitle:` at positional index 1 and `@:label(...)` strings must NOT be misclassified"
        );
    }

    #[test]
    fn template_extraction_covers_tuple_index_tuple_annotations_and_with_context_tails() {
        let src = r#"
fn msg(s: TextTemplate) -> (Int, Int) { (1, 2) }
fn optMsg(s: TextTemplate) -> (Int, Int)? { (1, 2) }
fn pairFn() -> (TextTemplate, Int) {
    return ("Returned", 0)
}
fn takePair(p: (TextTemplate, Int)) {}

let a = msg("under-dot-zero").0
let b = optMsg("under-safe-dot-zero")?.0
let (label, count): (TextTemplate, Int) = ("AnnotatedTuple", 1)
let ((nested, _), outer): ((TextTemplate?, Int), TextTemplate) = (("NestedOpt", 2), "OuterTuple")
let maybePair: (TextTemplate, Int)? = null
let elvisPair: (TextTemplate, Int) = maybePair ?: ("ElvisTuple", 3)
takePair(("ArgTuple", 4))

let internalKey = withContext(1) {
    "internal-key"
}
let spokenThenKey = withContext(1) {
    "SpokenBeforeTail"
    "internal-tail"
}
let tplTail: TextTemplate = withContext(1) {
    "TemplateTail"
}
let (ctxTpl, _): (TextTemplate, Int) = withContext(1) {
    ("ContextTuple", 5)
}
withContext(1) {
    "StatementDialogue"
}
"#;
        let tree = SyntaxTree::parse(src);
        assert!(tree.errors.is_empty(), "{:?}", tree.errors);
        let spans = extract_text_template_spans(&tree, &[]);
        let extracted: Vec<&str> = spans.iter().map(|s| &src[s.content.range()]).collect();
        assert_eq!(
            extracted,
            vec![
                "Returned",
                "under-dot-zero",
                "under-safe-dot-zero",
                "AnnotatedTuple",
                "NestedOpt",
                "OuterTuple",
                "ElvisTuple",
                "ArgTuple",
                "SpokenBeforeTail",
                "TemplateTail",
                "ContextTuple",
                "StatementDialogue",
            ]
        );

        // A shadowed `withContext` behaves as an ordinary call whose trailing block is a statement body.
        let shadowed_src = r#"
fn withContext(x: Int, body: () -> Unit) {}
let res = withContext(1) {
    "ShadowedBodyLine"
}
"#;
        let shadowed_tree = SyntaxTree::parse(shadowed_src);
        assert!(shadowed_tree.errors.is_empty(), "{:?}", shadowed_tree.errors);
        let shadowed_spans = extract_text_template_spans(&shadowed_tree, &[]);
        let shadowed_extracted: Vec<&str> = shadowed_spans
            .iter()
            .map(|s| &shadowed_src[s.content.range()])
            .collect();
        assert_eq!(shadowed_extracted, vec!["ShadowedBodyLine"]);
    }
}
