//! Pure HirakuScript string-literal analysis:
//! - `${...}` interpolation scanning and same-offset virtual source projection for completion/hover
//! - `TextTemplate` literal span discovery (without any knowledge of embedded markup syntax)

use std::collections::{BTreeMap, HashMap, HashSet};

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

/// Distinguishes `${expr}` from shorthand `$ident` string interpolations.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum InterpolationKind {
    Braced,
    Ident,
}

/// Byte spans of a `${...}` or `$ident` interpolation inside a HirakuScript string literal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InterpolationSpan {
    pub kind: InterpolationKind,
    /// Start byte of `${` or `$` in document coordinates.
    pub open_start: usize,
    /// Start byte of the inner expression (`open_start + 2` for `${`, `open_start + 1` for `$`).
    pub inner_start: usize,
    /// End byte of the inner expression (before `}`, or end of identifier for `$ident`).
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

/// Scans top-level `${...}` interpolations inside a `"..."`, `'...'`, or `"""..."""` string token.
///
/// Correctly handles backslash escapes (except in raw `"""..."""`), nested `{ ... }` braces,
/// nested string literals inside `${...}`, and unclosed `${...` while the user is actively typing.
pub fn scan_string_interpolations(source: &str, literal_span: Span) -> Vec<InterpolationSpan> {
    let Some(slice) = source.get(literal_span.start..literal_span.end) else {
        return Vec::new();
    };
    let bytes = slice.as_bytes();
    let (is_raw, content_start, content_end) = if slice.starts_with("\"\"\"") {
        let end = if slice.len() >= 6 && slice.ends_with("\"\"\"") {
            bytes.len() - 3
        } else {
            bytes.len()
        };
        (true, 3usize.min(bytes.len()), end)
    } else if matches!(bytes.first(), Some(b'"' | b'\'')) {
        let delim = bytes[0];
        let end = if bytes.len() >= 2 && bytes.last() == Some(&delim) {
            bytes.len() - 1
        } else {
            bytes.len()
        };
        (false, 1usize.min(bytes.len()), end)
    } else {
        (false, 0, bytes.len())
    };

    let mut out = Vec::new();
    let mut i = content_start;
    while i < content_end {
        if !is_raw && bytes[i] == b'\\' && i + 1 < content_end {
            // Skip escaped UTF-8 character safely.
            let next_len = slice[i + 1..]
                .chars()
                .next()
                .map_or(1, char::len_utf8);
            i = (i + 1 + next_len).min(content_end);
            continue;
        }
        if bytes[i] == b'$' && i + 1 < content_end && bytes[i + 1] == b'{' {
            let open_start = literal_span.start + i;
            let inner_start = open_start + 2;
            i += 2;
            let (end_rel, terminated) = scan_interpolation_body(slice, i, content_end);
            let inner_end = literal_span.start + end_rel;
            let close_end = if terminated {
                inner_end + 1
            } else {
                inner_end
            };
            out.push(InterpolationSpan {
                kind: InterpolationKind::Braced,
                open_start,
                inner_start,
                inner_end,
                close_end,
                terminated,
            });
            i = if terminated { end_rel + 1 } else { end_rel };
            continue;
        }
        if bytes[i] == b'$'
            && i + 1 < content_end
            && let Some(ident_len) =
                hiraku_script::lex::shorthand_interpolation_ident_len(&slice[i + 1..content_end])
        {
            let open_start = literal_span.start + i;
            let inner_start = open_start + 1;
            let end_rel = i + 1 + ident_len;
            let inner_end = literal_span.start + end_rel;
            out.push(InterpolationSpan {
                kind: InterpolationKind::Ident,
                open_start,
                inner_start,
                inner_end,
                close_end: inner_end,
                terminated: true,
            });
            i = end_rel;
            continue;
        }
        let ch_len = slice[i..].chars().next().map_or(1, char::len_utf8);
        i += ch_len;
    }
    out
}

fn scan_interpolation_body(slice: &str, start: usize, limit: usize) -> (usize, bool) {
    match hiraku_script::template::expression_end(&slice[start..limit]) {
        Some(len) => (start + len, true),
        None => (limit, false),
    }
}

/// Returns `(literal_span, interp_span)` if `byte_offset` lies inside a `${...}` expression
/// within a string literal token of `tree`.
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
        if !matches!(kind, LiteralKind::Str { .. } | LiteralKind::RawStr { .. }) {
            continue;
        }
        for interp in scan_string_interpolations(source, token.span) {
            if byte_offset >= interp.inner_start && byte_offset <= interp.inner_end {
                return Some((token.span, interp));
            }
        }
        // Bare unescaped `$` right before cursor inside a string (`"Hello $|"`): treat as an
        // empty `$ident` interpolation slot so typing `$` triggers normal LSP completions!
        if let Some((delim, content)) = string_literal_parts(source, token.span, kind)
            && byte_offset > content.start
            && byte_offset <= content.end
            && source.as_bytes()[byte_offset - 1] == b'$'
        {
            let is_escaped = if delim == StringDelimiter::RawTriple {
                false
            } else {
                let mut bs = 0usize;
                let mut pos = byte_offset - 1;
                while pos > content.start && source.as_bytes()[pos - 1] == b'\\' {
                    bs += 1;
                    pos -= 1;
                }
                bs % 2 == 1
            };
            if !is_escaped {
                return Some((
                    token.span,
                    InterpolationSpan {
                        kind: InterpolationKind::Ident,
                        open_start: byte_offset - 1,
                        inner_start: byte_offset,
                        inner_end: byte_offset,
                        close_end: byte_offset,
                        terminated: true,
                    },
                ));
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
/// Strings containing `${` are excluded because HirakuScript treats them as eager interpolated
/// `String` expressions rather than `TextTemplate` literals.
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
        if !scan_string_interpolations(source, token.span).is_empty() {
            continue;
        }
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
        TemplateCollector {
            params: &template_params,
            literals: &literal_lookup,
            found: &mut found,
        }.statements(&program.statements, TextPosition::Statement, false);
    } else {
        // On valid input the AST knows whether a branch tail is consumed.
        // The token fallback only sees a quoted string between braces.
        collect_from_tokens(tree, &template_params, &literal_lookup, &mut found);
    }

    found.into_values().collect()
}

/// Maps callable names (e.g. `"say"`, `"narrate"`, `"text"`, `"option"`, `"choice"`)
/// to the set of positional parameter indices whose declared type is `TextTemplate`
/// (plus named parameter names whose type is `TextTemplate`).
#[derive(Default)]
struct TemplateParamTable {
    positional: HashMap<String, HashSet<usize>>,
    named: HashMap<String, HashSet<String>>,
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
        for param in split_top_level_commas(params_str) {
            let trimmed = param.trim();
            if trimmed.is_empty() {
                continue;
            }
            if trimmed == "self" || trimmed.starts_with("self:") {
                continue;
            }
            let (param_name, ty_str) = match trimmed.split_once(':') {
                Some((n, t)) => (Some(n.trim()), t.trim()),
                None => (None, trimmed),
            };
            if is_text_template_type_str(ty_str) {
                self.positional
                    .entry(name.to_string())
                    .or_default()
                    .insert(positional_idx);
                if let Some(pname) = param_name {
                    self.named
                        .entry(name.to_string())
                        .or_default()
                        .insert(pname.to_string());
                }
            }
            positional_idx += 1;
        }
    }

    fn is_template_arg(&self, callee: &str, index: usize, label: Option<&str>) -> bool {
        if let Some(label) = label
            && self
                .named
                .get(callee)
                .is_some_and(|names| names.contains(label))
        {
            return true;
        }
        self.positional
            .get(callee)
            .is_some_and(|indices| indices.contains(&index))
    }
}

fn is_text_template_type_str(ty: &str) -> bool {
    let trimmed = ty.trim().trim_end_matches('?');
    trimmed == "TextTemplate"
        || trimmed
            .split('|')
            .any(|part| part.trim().trim_end_matches('?') == "TextTemplate")
}

fn is_text_template_type_expr(ty: &TypeExpr) -> bool {
    match &ty.kind {
        TypeExprKind::Named(name) => name == "TextTemplate",
        TypeExprKind::Nullable(inner) => is_text_template_type_expr(inner),
        TypeExprKind::Union(parts) => parts.iter().any(is_text_template_type_expr),
        _ => false,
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

    // Also include local `fn` declarations in the current file.
    if let Some(program) = &tree.ast {
        for stmt in &program.statements {
            if let Stmt::Function {
                name, parameters, ..
            } = stmt
            {
                let mut idx = 0usize;
                for p in parameters {
                    if p.name == "self" {
                        continue;
                    }
                    if p.ty.as_ref().is_some_and(is_text_template_type_expr) {
                        table
                            .positional
                            .entry(name.clone())
                            .or_default()
                            .insert(idx);
                        table
                            .named
                            .entry(name.clone())
                            .or_default()
                            .insert(p.name.clone());
                    }
                    idx += 1;
                }
            }
        }
    }

    table
}

#[derive(Clone, Copy)]
enum TextPosition {
    Statement,
    Value,
    Template,
}

impl TextPosition {
    fn value(template: bool) -> Self {
        if template { Self::Template } else { Self::Value }
    }
}

struct TemplateCollector<'a> {
    params: &'a TemplateParamTable,
    literals: &'a HashMap<(usize, usize), TextTemplateSpan>,
    found: &'a mut BTreeMap<(usize, usize), TextTemplateSpan>,
}

impl TemplateCollector<'_> {
    fn statements(&mut self, statements: &[Stmt], tail: TextPosition, returns_text: bool) {
        use TextPosition::{Statement, Value};
        for (index, stmt) in statements.iter().enumerate() {
            match stmt {
                Stmt::Expr(expr) => {
                    let position = if index + 1 == statements.len() { tail } else { Statement };
                    self.expr(expr, position, returns_text);
                }
                Stmt::Let { type_annotation, value, .. }
                | Stmt::Global { type_annotation, value: Some(value), .. } => {
                    let template = type_annotation.as_ref().is_some_and(is_text_template_type_expr);
                    self.expr(value, TextPosition::value(template), returns_text);
                }
                Stmt::Assign { target, value, .. } => {
                    self.expr(target, Value, returns_text);
                    self.expr(value, Value, returns_text);
                }
                Stmt::Return { value: Some(value), .. } => {
                    self.expr(value, TextPosition::value(returns_text), returns_text);
                }
                Stmt::While { condition, body, .. } => {
                    self.expr(condition, Value, returns_text);
                    self.statements(&body.statements, Statement, returns_text);
                }
                Stmt::Function { return_type, body, .. } => {
                    let template = return_type.as_ref().is_some_and(is_text_template_type_expr);
                    let tail = match return_type.as_ref().map(|ty| &ty.kind) {
                        None | Some(TypeExprKind::Unit) => Statement,
                        Some(TypeExprKind::Named(name)) if name == "Unit" || name == "Never" => Statement,
                        _ => TextPosition::value(template),
                    };
                    self.statements(&body.statements, tail, template);
                }
                Stmt::Property { ty, getter, setter, .. } => {
                    let template = is_text_template_type_expr(ty);
                    self.statements(&getter.statements, TextPosition::value(template), template);
                    if let Some((_, setter_body)) = setter {
                        self.statements(&setter_body.statements, Statement, false);
                    }
                }
                Stmt::Extend { methods, .. } => self.statements(methods, Statement, false),
                _ => {}
            }
        }
    }

    fn expr(&mut self, expr: &Expr, position: TextPosition, returns_text: bool) {
        use TextPosition::{Statement, Template, Value};
        match &expr.kind {
            ExprKind::String { .. } if matches!(position, Statement | Template) => {
                record_literal(expr.span, self.literals, self.found);
            }
            ExprKind::If { condition, then_block, else_block } => {
                self.expr(condition, Value, returns_text);
                self.statements(&then_block.statements, position, returns_text);
                if let Some(block) = else_block {
                    self.statements(&block.statements, position, returns_text);
                }
            }
            ExprKind::Binary { left, op, right } => {
                let operand = TextPosition::value(*op == BinaryOp::Colon);
                self.expr(left, operand, returns_text);
                self.expr(right, operand, returns_text);
            }
            ExprKind::Call { callee, arguments, trailing_block, .. } => {
                self.expr(callee, Value, returns_text);
                let name = extract_callee_name(callee);
                for (index, arg) in arguments.iter().enumerate() {
                    let template = name.as_deref().is_some_and(|name| {
                        self.params.is_template_arg(name, index, arg.label.as_deref())
                    });
                    self.expr(&arg.value, TextPosition::value(template), returns_text);
                }
                if let Some(block) = trailing_block {
                    self.statements(&block.statements, Statement, false);
                }
            }
            ExprKind::UnaryMinus(value)
            | ExprKind::Not(value)
            | ExprKind::NonNull(value)
            | ExprKind::Cast { value, .. }
            | ExprKind::Member { object: value, .. }
            | ExprKind::SafeMember { object: value, .. } => self.expr(value, Value, returns_text),
            ExprKind::Elvis { value, fallback } => {
                let operand = TextPosition::value(matches!(position, Template));
                self.expr(value, operand, returns_text);
                self.expr(fallback, operand, returns_text);
            }
            ExprKind::Tuple(items) | ExprKind::List(items) => {
                for item in items {
                    self.expr(item, Value, returns_text);
                }
            }
            ExprKind::StructLiteral(fields) | ExprKind::TypedStructLiteral { fields, .. } => {
                for field in fields {
                    self.expr(&field.value, Value, returns_text);
                }
            }
            ExprKind::Lambda { body, .. } | ExprKind::Block(body) => {
                self.statements(&body.statements, Statement, false);
            }
            ExprKind::When { value, arms } => {
                self.expr(value, Value, returns_text);
                for arm in arms {
                    self.statements(&arm.body.statements, position, returns_text);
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
    fn scans_double_single_and_raw_interpolations_including_nested_and_unclosed() {
        let src = r#"let a = "Hi ${player.name} and ${foo("x")}!"
let b = 'Count: ${n + 1}'
let c = """Raw ${x.y}"""
let d = "Unclosed ${pla""#;
        let tree = SyntaxTree::parse(src);
        let all: Vec<(String, bool)> = tree
            .tokens
            .iter()
            .filter_map(|t| match t.kind {
                TokenKind::Literal {
                    kind: LiteralKind::Str { .. } | LiteralKind::RawStr { .. },
                    ..
                } => Some(scan_string_interpolations(src, t.span)),
                _ => None,
            })
            .flatten()
            .map(|i| (src[i.inner_start..i.inner_end].to_string(), i.terminated))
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
let interp = "Hello ${name}"
"Standalone dialogue"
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
let computed = '${if true { "abc" } else { "cd" }}'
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
    let msg = '${if flag { let local = create(); local.name } else { selected.name }}'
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
            "'${if flag { let n = 1; n } else { let n = 2; n }}'",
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
            "let s = '${(if true { left } else { right }).}'",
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
    let msg = "Hi ${player.na} (${sco})"
    "Status #env.player.hp"
}
"#;
        service.open_or_update("demo.hks", crate::DocumentKind::Hks, src);

        // 1. Member completion inside `${player.na}`
        let na_cursor = src.find("player.na}").unwrap() + "player.na".len();
        let member_items = service.complete("demo.hks", na_cursor);
        assert!(
            member_items.iter().any(|item| item.label == "name"),
            "expected `name` inside ${{player.na}}, got: {member_items:?}"
        );

        // 2. Local variable completion inside `${sco}`
        let sco_cursor = src.find("sco}").unwrap() + "sco".len();
        let local_items = service.complete("demo.hks", sco_cursor);
        assert!(
            local_items.iter().any(|item| item.label == "score"),
            "expected `score` inside ${{sco}}, got: {local_items:?}"
        );

        // 3. Hover inside `${player.na}` (on `player`)
        let player_offset = src.find("${player.na}").unwrap() + 3;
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
    fn supports_dollar_ident_highlighting_completion_and_hover_without_false_positives() {
        let mut service = crate::LanguageService::default();
        let src = r#"struct Player { name: String }
fn demo(player: Player) {
    let score = 100
    let a = "Hi $player and $sc price $100"
    let b = "Trigger $"
}
"#;
        let snap = service.open_or_update("dollar.hks", crate::DocumentKind::Hks, src);

        // `$player` highlights `$` as StringInterpolation and `player` as Variable.
        let dollar_pos = src.find("$player").unwrap();
        assert!(snap.highlights.iter().any(|t| {
            t.span.start == dollar_pos
                && t.span.end == dollar_pos + 1
                && t.kind == crate::HighlightKind::StringInterpolation
        }));
        assert!(snap.highlights.iter().any(|t| {
            t.span.start == dollar_pos + 1
                && t.span.end == dollar_pos + "$player".len()
                && t.kind == crate::HighlightKind::Variable
        }));
        // `$100` stays plain `String` (not an identifier!).
        let price_pos = src.find("$100").unwrap();
        assert!(
            !snap.highlights.iter().any(|t| {
                t.span.start == price_pos && t.kind == crate::HighlightKind::StringInterpolation
            }),
            "$100 must not highlight as interpolation"
        );

        // Completion on `$sc` suggests `score` with replacement covering `sc`.
        let sc_cursor = src.find("$sc ").unwrap() + 3;
        let sc_items = service.complete("dollar.hks", sc_cursor);
        let score_item = sc_items
            .iter()
            .find(|i| i.label == "score")
            .expect("expected `score` on `$sc`");
        assert_eq!(&src[score_item.replacement.start..score_item.replacement.end], "sc");

        // Completion right after bare `$` suggests visible locals/params (`score`, `player`).
        let bare_cursor = src.find("Trigger $\"").unwrap() + "Trigger $".len();
        let bare_items = service.complete("dollar.hks", bare_cursor);
        assert!(bare_items.iter().any(|i| i.label == "score"));
        assert!(bare_items.iter().any(|i| i.label == "player"));

        // Hover on `player` inside `$player` resolves `Player`.
        let hover = service
            .hover("dollar.hks", dollar_pos + 2)
            .expect("hover on $player");
        assert!(hover.signature.contains("Player"), "{hover:?}");

        // Kotlin-consistent eager Unicode identifier scanning: `"你好$a你好"` scans `a你好`.
        let cjk = "\"你好$a你好\"";
        let cjk_interps = scan_string_interpolations(cjk, Span::new_with_end(0, cjk.len()));
        assert_eq!(cjk_interps.len(), 1);
        assert_eq!(
            &cjk[cjk_interps[0].inner_start..cjk_interps[0].inner_end],
            "a你好"
        );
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
}
