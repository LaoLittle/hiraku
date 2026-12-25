use std::{collections::BTreeMap, ops::Range};
use typst_syntax::{
    Source, SyntaxKind, SyntaxNode,
    ast::{self, AstNode, Expr},
};

use crate::{
    Document, TextError,
    library::{self, CallArgs, ContentNode, EvalValue, EvaluatedArg},
    template::{TextSnapshot, TextValue},
};

const MAX_BYTES: usize = 64 * 1024;
const MAX_DEPTH: usize = 64;
const MAX_NODES: usize = 16 * 1024;

pub fn parse(text: &str) -> Result<Document, TextError> {
    evaluate(text, Data::Plain)
}

fn source(text: &str) -> Result<Source, TextError> {
    if text.len() > MAX_BYTES {
        return Err(TextError::new(
            "rich text exceeds the 64 KiB limit",
            0..text.len(),
        ));
    }
    let source = Source::detached(text);
    if let Some(error) = source.root().errors_and_warnings().0.first() {
        let range = match error.span.get() {
            typst_syntax::DiagSpanKind::Number { num, sub_range, .. } => {
                source.range(num, sub_range)
            }
            _ => None,
        }
        .unwrap_or(0..0);
        return Err(TextError::new(error.message.to_string(), range));
    }
    Ok(source)
}

pub fn parse_with_snapshot(text: &str, snapshot: &TextSnapshot) -> Result<Document, TextError> {
    evaluate(text, Data::Snapshot(snapshot))
}

fn evaluate(text: &str, data: Data<'_>) -> Result<Document, TextError> {
    let source = source(text)?;
    let mut evaluator = Evaluator::new(&source, data);
    let content = evaluator.eval_markup(source.root().cast().expect("markup"), 0)?;
    crate::runtime::render_document(&content)
}

/// Returns `true` if `key` is a valid non-empty localization key (`[A-Za-z0-9._:-]`).
pub(crate) fn is_valid_text_id(key: &str) -> bool {
    !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IdArgKind {
    Content,
    Str,
}

fn validate_text_id(key: &str, range: Range<usize>) -> Result<(), TextError> {
    if key.is_empty() {
        return Err(TextError::new("`#id[key]` key must not be empty", range));
    }
    if !is_valid_text_id(key) {
        return Err(TextError::new(
            "`#id[key]` key must contain only ASCII letters, digits, `.`, `_`, `:`, or `-`",
            range,
        ));
    }
    Ok(())
}

/// Extract and strip an optional top-level `#id[key]` (or legacy `#id("key")`)
/// directive from rich text, including when the line begins with a literal
/// `- `, `+ `, `01. `, or `/ term: ` prefix (`ListItem` / `EnumItem` / `TermItem`).
pub(crate) fn extract_text_id(
    text: &str,
) -> Result<(String, Option<crate::template::TextIdSpec>), TextError> {
    if !text.contains("#id") {
        return Ok((text.to_owned(), None));
    }
    let source = source(text)?;
    let mut clean = String::with_capacity(text.len());
    let mut found: Option<crate::template::TextIdSpec> = None;
    let mut cursor = 0usize;
    extract_id_from_top_node(
        source.root(),
        text,
        &source,
        &mut cursor,
        &mut clean,
        &mut found,
    )?;
    if found.is_some() && clean.is_empty() {
        return Err(TextError::new(
            "`#id[key]` cannot mark empty text",
            0..text.len(),
        ));
    }
    Ok((clean, found))
}

fn extract_id_from_top_node(
    parent: &SyntaxNode,
    text: &str,
    source: &Source,
    cursor: &mut usize,
    clean: &mut String,
    found: &mut Option<crate::template::TextIdSpec>,
) -> Result<(), TextError> {
    let children: Vec<_> = parent.children().collect();
    let mut index = 0usize;
    while index < children.len() {
        let node = children[index];
        let len = node.len();
        if node.kind() == SyntaxKind::Hash
            && index + 1 < children.len()
            && let Some(Expr::FuncCall(call)) = children[index + 1].cast::<Expr>()
            && matches!(call.callee(), Expr::Ident(ident) if ident.get() == "id")
        {
            let call_node = children[index + 1];
            let call_end = *cursor + len + call_node.len();
            let (key, _) = parse_id_call(call, source, *cursor..call_end)?;
            if found.is_some() {
                return Err(TextError::new(
                    "a translatable text literal may contain at most one `#id[key]`",
                    *cursor..call_end,
                ));
            }
            *found = Some(crate::template::TextIdSpec::Explicit(key));
            *cursor = call_end;
            index += 2;
            if index < children.len() && children[index].kind() == SyntaxKind::Semicolon {
                *cursor += children[index].len();
                index += 1;
            }
            continue;
        }
        if matches!(
            node.kind(),
            SyntaxKind::Markup
                | SyntaxKind::ListItem
                | SyntaxKind::EnumItem
                | SyntaxKind::TermItem
        ) {
            extract_id_from_top_node(node, text, source, cursor, clean, found)?;
            index += 1;
            continue;
        }
        clean.push_str(&text[*cursor..*cursor + len]);
        *cursor += len;
        index += 1;
    }
    Ok(())
}

fn parse_id_call(
    call: ast::FuncCall<'_>,
    source: &Source,
    range: Range<usize>,
) -> Result<(String, IdArgKind), TextError> {
    let mut items = call.args().items();
    let Some(ast::Arg::Pos(arg)) = items.next() else {
        return Err(TextError::new(
            "`#id[key]` expects a single key in brackets (e.g. `#id[speaker.hero]`)",
            range,
        ));
    };
    if items.next().is_some() {
        return Err(TextError::new(
            "`#id[key]` expects exactly one argument",
            range,
        ));
    }
    match arg {
        Expr::ContentBlock(block) => {
            let block_range = source
                .find(block.span())
                .map(|node| node.range())
                .ok_or_else(|| {
                    TextError::new(
                        "`#id[key]` content block span could not be resolved",
                        range.clone(),
                    )
                })?;
            let raw = source.text().get(block_range).ok_or_else(|| {
                TextError::new(
                    "`#id[key]` content block range is out of bounds",
                    range.clone(),
                )
            })?;
            let key = raw
                .strip_prefix('[')
                .and_then(|s| s.strip_suffix(']'))
                .ok_or_else(|| {
                    TextError::new("`#id[key]` expects a key enclosed in `[...]`", range.clone())
                })?;
            validate_text_id(key, range)?;
            Ok((key.to_owned(), IdArgKind::Content))
        }
        Expr::Str(value) => {
            let key = value.get();
            validate_text_id(key.as_str(), range)?;
            Ok((key.to_string(), IdArgKind::Str))
        }
        Expr::Int(_) => Err(TextError::new(
            "integer `#id(n)` salt has been removed; use an explicit key like `#id[key]`",
            range,
        )),
        Expr::Unary(unary)
            if matches!(unary.op(), ast::UnOp::Neg | ast::UnOp::Pos)
                && matches!(unary.expr(), Expr::Int(_)) =>
        {
            Err(TextError::new(
                "integer `#id(n)` salt has been removed; use an explicit key like `#id[key]`",
                range,
            ))
        }
        _ => Err(TextError::new(
            "`#id[key]` expects a key in brackets (e.g. `#id[speaker.hero]`) or a string key",
            range,
        )),
    }
}

/// Statically validate `text` and collect its distinct `#env` field paths.
pub(crate) fn env_paths(text: &str) -> Result<Vec<String>, TextError> {
    let source = source(text)?;
    let mut evaluator = Evaluator::new(&source, Data::Collect(Vec::new()));
    let content = evaluator.eval_markup(source.root().cast().expect("markup"), 0)?;
    // Validate static constraints (such as non-empty ruby base when literal) too.
    validate_collected_ruby(&content)?;
    let Data::Collect(paths) = evaluator.data else {
        unreachable!("collecting evaluator keeps its mode")
    };
    Ok(paths)
}

fn validate_collected_ruby(node: &ContentNode) -> Result<(), TextError> {
    fn check(node: &ContentNode, in_ruby: bool) -> Result<(bool, bool, bool), TextError> {
        // Returns `(has_text, has_placeholder, has_newline)`
        match node {
            ContentNode::Empty => Ok((false, false, false)),
            ContentNode::Placeholder => Ok((false, true, false)),
            ContentNode::Text(s) => Ok((!s.is_empty(), false, s.contains(['\n', '\r']))),
            ContentNode::Linebreak => Ok((true, false, true)),
            ContentNode::LayoutBreak(_) => Ok((false, false, false)),
            ContentNode::Sequence(items) => {
                let (mut t, mut p, mut nl) = (false, false, false);
                for item in items {
                    let (ct, cp, cnl) = check(item, in_ruby)?;
                    t |= ct;
                    p |= cp;
                    nl |= cnl;
                }
                Ok((t, p, nl))
            }
            ContentNode::SingleLine(body) => {
                let (t, p, _) = check(body, in_ruby)?;
                Ok((t, p, false))
            }
            ContentNode::Strong(b)
            | ContentNode::Emph(b)
            | ContentNode::Strike(b)
            | ContentNode::Underline(b)
            | ContentNode::Overline(b)
            | ContentNode::Smallcaps(b)
            | ContentNode::Highlight { body: b, .. }
            | ContentNode::Color { body: b, .. }
            | ContentNode::Family { body: b, .. }
            | ContentNode::StyledText { body: b, .. }
            | ContentNode::Case { body: b, .. }
            | ContentNode::Compact(b) => check(b, in_ruby),
            ContentNode::Ruby { body, range, .. } => {
                if in_ruby {
                    return Err(TextError::new(
                        "ruby requires nonempty single-line base; nested ruby is disabled",
                        range.clone(),
                    ));
                }
                let (has_text, has_placeholder, has_nl) = check(body, true)?;
                if (!has_text && !has_placeholder) || has_nl {
                    return Err(TextError::new(
                        "ruby requires nonempty single-line base; nested ruby is disabled",
                        range.clone(),
                    ));
                }
                Ok((true, has_placeholder, false))
            }
        }
    }
    check(node, false).map(|_| ())
}

/// Where `env.path` reads come from.
enum Data<'a> {
    /// Rendered rich text: `env` is unavailable.
    Plain,
    /// Template validation: record paths, bind placeholders.
    Collect(Vec<String>),
    Snapshot(&'a TextSnapshot),
}

struct Evaluator<'a> {
    source: &'a Source,
    data: Data<'a>,
    bindings: BTreeMap<String, EvalValue>,
    nodes: usize,
}

/// `env.a.b` as `a.b`; `None` when `expr` is not a field chain rooted at `env`.
fn env_path(expr: Expr<'_>) -> Option<String> {
    let mut fields = Vec::new();
    let mut current = expr;
    loop {
        match current {
            Expr::FieldAccess(access) => {
                fields.push(access.field().get().to_string());
                current = access.target();
            }
            Expr::Ident(name) if name.get() == "env" => break,
            _ => return None,
        }
    }
    fields.reverse();
    Some(fields.join("."))
}

impl<'a> Evaluator<'a> {
    fn new(source: &'a Source, data: Data<'a>) -> Self {
        Self {
            source,
            data,
            bindings: library::builtin_bindings(),
            nodes: 0,
        }
    }

    fn range(&self, expr: Expr<'_>) -> Range<usize> {
        self.source
            .find(expr.span())
            .map(|node| node.range())
            .unwrap_or(0..0)
    }

    fn node_range(&self, node: &SyntaxNode) -> Range<usize> {
        self.source
            .find(node.span())
            .map(|linked| linked.range())
            .unwrap_or(0..0)
    }

    fn error(&self, expr: Expr<'_>, message: impl Into<String>) -> TextError {
        TextError::new(message, self.range(expr))
    }

    fn check(&mut self, expr: Expr<'_>, depth: usize) -> Result<(), TextError> {
        self.nodes += 1;
        if depth > MAX_DEPTH || self.nodes > MAX_NODES {
            return Err(self.error(expr, "rich text evaluation limit exceeded"));
        }
        Ok(())
    }

    fn check_node(&mut self, node: &SyntaxNode, depth: usize) -> Result<(), TextError> {
        self.nodes += 1;
        if depth > MAX_DEPTH || self.nodes > MAX_NODES {
            return Err(TextError::new(
                "rich text evaluation limit exceeded",
                self.node_range(node),
            ));
        }
        Ok(())
    }

    fn scalar(&self, value: &TextValue, range: Range<usize>) -> Result<EvalValue, TextError> {
        if let TextValue::String(value) = value
            && value.len() > MAX_BYTES
        {
            return Err(TextError::new(
                "text value exceeds the 64 KiB limit",
                range,
            ));
        }
        Ok(match value {
            TextValue::Int(value) => EvalValue::Int(*value),
            TextValue::Bool(value) => EvalValue::Bool(*value),
            TextValue::Float(value) if value.is_finite() => EvalValue::Float(*value),
            TextValue::String(value) => EvalValue::Str(value.clone()),
            TextValue::UInt(value) => match i64::try_from(*value) {
                Ok(value) => EvalValue::Int(value),
                Err(_) => EvalValue::Str(value.to_string()),
            },
            TextValue::Null => return Err(TextError::new("text value is null", range)),
            _ => {
                return Err(TextError::new(
                    "text value must be a finite scalar",
                    range,
                ));
            }
        })
    }

    fn eval_env(&mut self, expr: Expr<'_>, path: String) -> Result<EvalValue, TextError> {
        let range = self.range(expr);
        if path.is_empty() {
            return Err(TextError::new(
                "`env` must be followed by a field path such as `env.name`",
                range,
            ));
        }
        let snapshot = match &mut self.data {
            Data::Plain => {
                return Err(TextError::new("`env` values require a data snapshot", range));
            }
            Data::Collect(paths) => {
                if !paths.contains(&path) {
                    paths.push(path);
                }
                return Ok(EvalValue::Placeholder);
            }
            Data::Snapshot(snapshot) => *snapshot,
        };
        let value = snapshot.resolve(&path, range.clone())?;
        self.scalar(value, range)
    }

    fn eval_markup(&mut self, markup: ast::Markup<'_>, depth: usize) -> Result<ContentNode, TextError> {
        let saved = self.bindings.clone();
        let mut items = Vec::new();
        for expr in markup.exprs() {
            if matches!(expr, Expr::LetBinding(_)) {
                self.eval_expr(expr, depth + 1)?;
            } else if matches!(expr, Expr::Text(_)) {
                self.check(expr, depth)?;
                let range = self.range(expr);
                items.push(ContentNode::Text(self.source.text()[range].to_owned()));
            } else {
                let range = self.range(expr);
                let val = self.eval_expr(expr, depth + 1)?;
                let node = library::value_to_content(val, range)?;
                if !matches!(node, ContentNode::Empty) {
                    items.push(node);
                }
            }
        }
        self.bindings = saved;
        Ok(match items.len() {
            0 => ContentNode::Empty,
            1 => items.into_iter().next().expect("single item"),
            _ => ContentNode::Sequence(items),
        })
    }

    /// Walk a `ListItem`, `EnumItem`, or `TermItem` CST node in exact source order:
    /// emit non-markup marker/delimiter/space leaves verbatim and recursively evaluate
    /// any `Markup` (or nested item) children.
    fn eval_list_like_node(&mut self, node: &SyntaxNode, depth: usize) -> Result<ContentNode, TextError> {
        self.check_node(node, depth)?;
        let mut parts = Vec::new();
        for child in node.children() {
            match child.kind() {
                SyntaxKind::LineComment | SyntaxKind::BlockComment => {}
                SyntaxKind::Markup => {
                    if let Some(markup) = child.cast::<ast::Markup>() {
                        let inner = self.eval_markup(markup, depth + 1)?;
                        if !matches!(inner, ContentNode::Empty) {
                            parts.push(inner);
                        }
                    }
                }
                SyntaxKind::ListItem | SyntaxKind::EnumItem | SyntaxKind::TermItem => {
                    let inner = self.eval_list_like_node(child, depth + 1)?;
                    if !matches!(inner, ContentNode::Empty) {
                        parts.push(inner);
                    }
                }
                _ => {
                    let leaf = child.leaf_text();
                    if !leaf.is_empty() {
                        parts.push(ContentNode::Text(leaf.to_string()));
                    }
                }
            }
        }
        Ok(match parts.len() {
            0 => ContentNode::Empty,
            1 => parts.into_iter().next().expect("single part"),
            _ => ContentNode::Sequence(parts),
        })
    }

    fn eval_expr(&mut self, expr: Expr<'_>, depth: usize) -> Result<EvalValue, TextError> {
        self.check(expr, depth)?;
        Ok(match expr {
            Expr::Text(value) => EvalValue::Str(value.get().to_string()),
            Expr::Space(value) => EvalValue::Str(value.to_untyped().leaf_text().to_string()),
            Expr::Shorthand(value) => EvalValue::Str(value.to_untyped().leaf_text().to_string()),
            Expr::SmartQuote(value) => EvalValue::Str(value.to_untyped().leaf_text().to_string()),
            Expr::Parbreak(value) => EvalValue::Str(value.to_untyped().leaf_text().to_string()),
            Expr::ListItem(_) | Expr::EnumItem(_) | Expr::TermItem(_) => {
                EvalValue::Content(self.eval_list_like_node(expr.to_untyped(), depth)?)
            }
            Expr::Linebreak(_) => EvalValue::Content(ContentNode::Linebreak),
            Expr::Escape(value) => EvalValue::Str(value.get().to_string()),
            Expr::Raw(raw) => {
                let mut text = String::new();
                for (index, line) in raw.lines().enumerate() {
                    if index > 0 {
                        text.push('\n');
                    }
                    text.push_str(line.get().as_str());
                }
                EvalValue::Str(text)
            }
            Expr::Str(value) => EvalValue::Str(value.get().to_string()),
            Expr::Int(value) => EvalValue::Int(value.get()),
            Expr::Float(value) => EvalValue::Float(value.get()),
            Expr::Numeric(value) => {
                let (num, unit) = value.get();
                EvalValue::from_numeric(num, unit, self.range(expr))?
            }
            Expr::Bool(value) => EvalValue::Bool(value.get()),
            Expr::None(_) => EvalValue::None,
            Expr::Auto(_) => EvalValue::Auto,
            Expr::Unary(unary)
                if matches!(unary.op(), ast::UnOp::Neg | ast::UnOp::Pos)
                    && matches!(
                        unary.expr(),
                        Expr::Int(_) | Expr::Float(_) | Expr::Numeric(_)
                    ) =>
            {
                let sign = if unary.op() == ast::UnOp::Neg { -1.0 } else { 1.0 };
                match unary.expr() {
                    Expr::Int(v) => {
                        let n = if unary.op() == ast::UnOp::Neg {
                            v.get()
                                .checked_neg()
                                .ok_or_else(|| self.error(expr, "integer literal overflow"))?
                        } else {
                            v.get()
                        };
                        EvalValue::Int(n)
                    }
                    Expr::Float(v) => EvalValue::Float(sign * v.get()),
                    Expr::Numeric(v) => {
                        let (num, unit) = v.get();
                        EvalValue::from_numeric(sign * num, unit, self.range(expr))?
                    }
                    _ => unreachable!(),
                }
            }
            Expr::FieldAccess(access) => {
                if let Some(path) = env_path(expr) {
                    return self.eval_env(expr, path);
                }
                // Check `sym.<name>(.<modifier>)*` (or a `#let`-bound symbol variable with `.modifier`)
                let target = match access.target() {
                    Expr::Ident(ident) if ident.get() == "sym" => {
                        EvalValue::SymModule(codex::SYM, true)
                    }
                    Expr::FieldAccess(_) | Expr::Ident(_) => {
                        let inner = self.eval_expr(access.target(), depth + 1)?;
                        if !matches!(
                            inner,
                            EvalValue::SymModule(_, _)
                                | EvalValue::Symbol(_)
                                | EvalValue::Placeholder
                        ) {
                            return Err(self.error(
                                expr,
                                "text may read data only as `env.path.to.field` or `sym.name`; calls, operators and indices are forbidden",
                            ));
                        }
                        if matches!(inner, EvalValue::Placeholder) {
                            return Err(self.error(
                                expr,
                                "text may read data only as `env.path.to.field`; calls, operators and indices are forbidden",
                            ));
                        }
                        inner
                    }
                    _ => {
                        return Err(self.error(
                            expr,
                            "text may read data only as `env.path.to.field` or `sym.name`; calls, operators and indices are forbidden",
                        ));
                    }
                };
                let field = access.field();
                let field_range = self
                    .source
                    .find(field.span())
                    .map(|n| n.range())
                    .unwrap_or_else(|| self.range(expr));
                library::step_sym_value(target, field.get().as_str(), field_range)?
            }
            Expr::Parenthesized(inner) => self.eval_expr(inner.expr(), depth + 1)?,
            Expr::ContentBlock(value) => {
                EvalValue::Content(self.eval_markup(value.body(), depth + 1)?)
            }
            Expr::Strong(value) => EvalValue::Content(ContentNode::Strong(Box::new(
                self.eval_markup(value.body(), depth + 1)?,
            ))),
            Expr::Emph(value) => EvalValue::Content(ContentNode::Emph(Box::new(
                self.eval_markup(value.body(), depth + 1)?,
            ))),
            Expr::Ident(value) => {
                let name = value.get();
                if name == "env" {
                    return self.eval_env(expr, String::new());
                }
                if name == "sym" {
                    return Err(self.error(
                        expr,
                        "`sym` must be followed by a symbol name such as `sym.heart`",
                    ));
                }
                self.bindings
                    .get(name.as_str())
                    .cloned()
                    .ok_or_else(|| self.error(expr, format!("unknown text constant `{name}`")))?
            }
            Expr::LetBinding(value) => {
                let ast::LetBindingKind::Normal(ast::Pattern::Normal(Expr::Ident(name))) =
                    value.kind()
                else {
                    return Err(self.error(
                        expr,
                        "only simple text constants are allowed; functions and destructuring are disabled",
                    ));
                };
                let name = name.get().to_string();
                if name == "env" {
                    return Err(self.error(expr, "`env` is reserved for captured text values"));
                }
                if name == "sym" || library::is_func(&name) {
                    return Err(self.error(expr, "text library functions cannot be shadowed"));
                }
                let init = value
                    .init()
                    .ok_or_else(|| self.error(expr, "text constants require an initializer"))?;
                let evaluated = self.eval_expr(init, depth + 1)?;
                self.bindings.insert(name, evaluated);
                EvalValue::None
            }
            Expr::FuncCall(call) => {
                let Expr::Ident(name) = call.callee() else {
                    return Err(
                        self.error(expr, "only calls to the Hiraku text library are allowed")
                    );
                };
                let name = name.get();
                let call_range = self.range(expr);
                if name == "id" {
                    if matches!(self.data, Data::Collect(_)) {
                        return Err(self.error(
                            expr,
                            "`#id[key]` must appear at the top level of a translatable string literal",
                        ));
                    }
                    parse_id_call(call, self.source, call_range)?;
                    return Ok(EvalValue::Content(ContentNode::Empty));
                }
                if !library::is_func(name.as_str()) {
                    return Err(self.error(
                        expr,
                        format!(
                            "unknown Hiraku text function `{name}`; the Typst standard library is disabled"
                        ),
                    ));
                }
                let mut evaluated_args = Vec::new();
                for arg in call.args().items() {
                    match arg {
                        ast::Arg::Pos(pos_expr) => {
                            let arg_range = self.range(pos_expr);
                            let val = self.eval_expr(pos_expr, depth + 1)?;
                            evaluated_args.push(EvaluatedArg {
                                name: None,
                                value: val,
                                range: arg_range,
                            });
                        }
                        ast::Arg::Named(named) => {
                            let ident = named.name();
                            let ident_str = ident.get().as_str();
                            let ident_range = self
                                .source
                                .find(ident.span())
                                .map(|n| n.range())
                                .unwrap_or_else(|| call_range.clone());
                            if ident_str.is_empty() || !typst_syntax::is_ident(ident_str) {
                                return Err(TextError::new(
                                    format!("invalid argument name `{ident_str}`"),
                                    ident_range,
                                ));
                            }
                            let val_expr = named.expr();
                            let val_range = self.range(val_expr);
                            let val = self.eval_expr(val_expr, depth + 1)?;
                            evaluated_args.push(EvaluatedArg {
                                name: Some((ident_str.to_owned(), ident_range)),
                                value: val,
                                range: val_range,
                            });
                        }
                        ast::Arg::Spread(spread) => {
                            let spread_range = self
                                .source
                                .find(spread.span())
                                .map(|n| n.range())
                                .unwrap_or_else(|| call_range.clone());
                            return Err(TextError::new(
                                "spread text arguments are disabled",
                                spread_range,
                            ));
                        }
                    }
                }
                library::call_builtin(name.as_str(), CallArgs::new(call_range, evaluated_args))?
            }
            _ => {
                return Err(self.error(
                    expr,
                    format!(
                        "Typst {:?} is not allowed in VN inline text",
                        expr.to_untyped().kind()
                    ),
                ));
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU16;

    use super::*;

    #[test]
    fn dynamic_literal_never_interprets_markup_or_template_selectors() {
        let text = "　*sniff* ${name} #br; #ruby(\"a\")[A] \\ \t\n行";
        assert_eq!(parse(&crate::literal(text)).unwrap(), Document::plain(text));
    }

    #[test]
    fn scoped_font_families_round_trip_with_styles_and_ruby() {
        let document = parse(
            r#"前#family("Source Han Sans JP")[#strong[漢]#family("Inner \"Face\"")[#ruby("じ")[字]]後]外"#,
        )
        .expect("scoped families");
        assert_eq!(document.text, "前漢字後外");
        assert_eq!(document.families.len(), 2);
        let family = |i: usize| document.family(document.styles[i]).map(AsRef::as_ref);
        assert_eq!(family(0), None);
        assert_eq!(family(1), Some("Source Han Sans JP"));
        assert_eq!(family(2), Some("Inner \"Face\""));
        assert_eq!(family(3), family(1));
        assert_eq!(family(4), None);
        assert!(document.styles[1].bold);
        assert_eq!(
            parse(&document.to_markup()).expect("canonical markup"),
            document
        );
    }

    #[test]
    fn timetable_text_preserves_ranges_and_multiple_linebreaks() {
        let source = "6:00～10:00#br;Morning#br;#br;10:00～12:00#br;Activities#br;(Schedule)#br;#br;22:00～6:00#br;Night";
        let document = parse(source).expect("plain timetable text");
        assert!(document.text.contains("6:00～10:00"));
        assert!(document.text.contains("Morning"));
        assert!(document.text.contains("Night"));
    }

    #[test]
    fn empty_list_markers_are_literal_ui_labels() {
        for source in ["-", "- ", "-\n-", "#text(\"-\")"] {
            let expected = if source.starts_with('#') { "-" } else { source };
            assert_eq!(parse(source).expect("literal label").text, expected);
            assert_eq!(
                parse_with_snapshot(source, &TextSnapshot::default())
                    .expect("literal template label")
                    .text,
                expected,
            );
        }
        assert_eq!(parse("- Alice").expect("literal list item").text, "- Alice");
    }

    #[test]
    fn implicit_list_enum_and_term_items_preserve_exact_prefixes_and_rich_bodies() {
        let hp = parse(r##"- 10 #color("#ff0000")[HP]"##).expect("list item with color");
        assert_eq!(hp.text, "- 10 HP");
        assert_eq!(hp.styles[0].color, None);
        assert_eq!(hp.styles[5].color, Some([0xff, 0x00, 0x00, 0xff]));
        assert_eq!(hp.styles[6].color, Some([0xff, 0x00, 0x00, 0xff]));

        let plus = parse("+ 50 Gold").expect("plus enum item");
        assert_eq!(plus.text, "+ 50 Gold");

        let zero_padded = parse("01. *夏日重现*").expect("zero-padded enum item");
        assert_eq!(zero_padded.text, "01. 夏日重现");
        assert!(!zero_padded.styles[0].bold);
        assert!(!zero_padded.styles[3].bold);
        assert!(zero_padded.styles[4].bold);
        assert!(zero_padded.styles[7].bold);

        let nested_strong = parse("#strong[- nested]").expect("nested list inside strong");
        assert_eq!(nested_strong.text, "- nested");
        assert!(nested_strong.styles.iter().all(|s| s.bold));

        let term = parse("/ *HP*: #color(green)[100] / 100").expect("term item");
        assert_eq!(term.text, "/ HP: 100 / 100");
        assert!(!term.styles[0].bold);
        assert!(term.styles[2].bold);
        assert!(term.styles[3].bold);
        assert!(!term.styles[4].bold);
        assert_eq!(term.styles[6].color, Some([0x2e, 0xcc, 0x40, 0xff]));
    }

    #[test]
    fn explicit_list_and_enum_functions_render_items_with_styles_and_ruby() {
        let list_doc = parse(
            r#"#list([*Sword*], [#ruby("ぽーしょん")[Potion]], marker: "▸ ", indent: "  ")"#,
        )
        .expect("explicit list");
        assert_eq!(list_doc.text, "  ▸ Sword\n  ▸ Potion");
        assert!(!list_doc.styles[2].bold);
        assert!(list_doc.styles[4].bold);
        assert_eq!(list_doc.ruby.len(), 1);
        assert_eq!(list_doc.ruby[0].reading, "ぽーしょん");
        let ruby_slice: String = list_doc
            .text
            .chars()
            .skip(list_doc.ruby[0].start as usize)
            .take((list_doc.ruby[0].end - list_doc.ruby[0].start) as usize)
            .collect();
        assert_eq!(ruby_slice, "Potion");

        let enum_doc = parse(
            r#"#enum([第一章], [*第二章*], start: 9, numbering: "01.", indent: "> ")"#,
        )
        .expect("explicit zero-padded enum");
        assert_eq!(enum_doc.text, "> 09. 第一章\n> 10. 第二章");
        assert!(enum_doc.styles.last().unwrap().bold);
    }

    #[test]
    fn curated_typst_tier1_symbols_colors_case_and_raw_work() {
        let sym_doc = parse(
            "#sym.dash.em #sym.heart #sym.music #sym.dots #sym.suit.heart.stroked #sym.note.eighth.alt #sym.arrow.r",
        )
        .expect("sym");
        assert_eq!(sym_doc.text, "— ♥ ♪ … ♡ ♪ →");

        let colors_doc = parse(
            r##"#color(red)[R]#color(rgb(0, 128, 255))[B]#color(luma(100))[G]#color(oklab(70%, 0.1, -0.1))[O]#color(oklch(75%, 0.15, 140deg))[C]"##,
        )
        .expect("colors");
        assert_eq!(colors_doc.text, "RBGOC");
        assert_eq!(colors_doc.styles[0].color, Some([0xff, 0x41, 0x36, 0xff]));
        assert_eq!(colors_doc.styles[1].color, Some([0, 128, 255, 255]));
        assert_eq!(colors_doc.styles[2].color, Some([100, 100, 100, 255]));
        assert!(colors_doc.styles[3].color.is_some());
        assert!(colors_doc.styles[4].color.is_some());

        let case_doc = parse(r#"#upper[*hello* #ruby("わーるど")[world]] #lower("LOUD")"#)
            .expect("case transforms");
        assert_eq!(case_doc.text, "HELLO WORLD loud");
        assert!(case_doc.styles[0].bold);
        assert_eq!(case_doc.ruby[0].reading, "わーるど");

        let raw_doc = parse("Code: `*not bold* #not_a_call`!").expect("inline raw");
        assert_eq!(raw_doc.text, "Code: *not bold* #not_a_call!");
        assert!(raw_doc.styles.iter().all(|s| !s.bold));
    }

    #[test]
    fn curated_typst_tier2_inline_styles_and_to_markup_round_trip() {
        let styled = parse(
            r#"H#sub[2]O x#super[2] #highlight[warn] #highlight(fill: aqua)[info] #overline[top] #smallcaps[Hello] #text(fill: lime, font: "Noto Serif", weight: "bold", style: "italic", size: 1.25em, baseline: -0.15em)[Rich]#h(1em)End"#,
        )
        .expect("tier 2 styles");

        assert!(styled.text.starts_with("H2O x2 warn info top Hello Rich\u{2003}End"));
        // `2` in H#sub[2]O
        assert_eq!(styled.styles[1].size_scale_permille, NonZeroU16::new(700));
        assert_eq!(styled.styles[1].baseline_permille, 200);
        // `2` in x#super[2]
        assert_eq!(styled.styles[5].size_scale_permille, NonZeroU16::new(700));
        assert_eq!(styled.styles[5].baseline_permille, -350);
        // `#highlight[warn]`
        assert_eq!(
            styled.styles[7].highlight,
            Some(crate::library::DEFAULT_HIGHLIGHT_RGBA)
        );
        // `#overline[top]`
        let top_idx = styled.text.find("top").unwrap();
        let top_char_idx = styled.text[..top_idx].chars().count();
        assert!(styled.styles[top_char_idx].overline);
        // `#smallcaps[Hello]` preserves original case in `Document::text`
        let hello_char_idx = styled.text[..styled.text.find("Hello").unwrap()].chars().count();
        assert!(styled.styles[hello_char_idx].smallcaps);
        // `#text(...)`
        let rich_char_idx = styled.text[..styled.text.find("Rich").unwrap()].chars().count();
        let rich_style = styled.styles[rich_char_idx];
        assert!(rich_style.bold);
        assert!(rich_style.italic);
        assert_eq!(rich_style.color, Some([0x01, 0xff, 0x70, 0xff]));
        assert_eq!(
            styled.family(rich_style).map(AsRef::as_ref),
            Some("Noto Serif")
        );
        assert_eq!(rich_style.size_scale_permille, NonZeroU16::new(1250));
        assert_eq!(rich_style.baseline_permille, -150);

        // Full round-trip through `Document::to_markup()`!
        let markup = styled.to_markup();
        let reparsed = parse(&markup).expect("round-trip markup");
        assert_eq!(reparsed, styled);
    }

    #[test]
    fn errors_report_original_utf8_byte_offsets() {
        let source = "漢字 #image(\"x\")";
        let error = parse(source).expect_err("disabled function");
        assert!(source.is_char_boundary(error.range.start));
        assert_eq!(&source[error.range], "image(\"x\")");
    }
}
