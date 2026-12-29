use std::{
    collections::{BTreeMap, HashSet},
    ops::Range,
};

use serde::{Deserialize, Serialize};

use crate::{
    Document, TextError,
    library::{self, CallArgs, ContentHandle, ContentNode, EvalValue, EvaluatedArg},
    syntax::{self, Expr, Markup, MarkupItem, Parsed, UnaryOp},
    template::{TextSnapshot, TextValue},
};

const MAX_BYTES: usize = 64 * 1024;
const MAX_EVAL_BYTES: usize = 4 * MAX_BYTES;
const MAX_DEPTH: usize = 64;
const MAX_NODES: usize = 16 * 1024;
const MAX_EVAL_NODES: usize = 4 * MAX_NODES;

pub fn parse(text: &str) -> Result<Document, TextError> {
    evaluate(text, Data::Plain)
}

fn parse_checked(text: &str) -> Result<Parsed, TextError> {
    if text.len() > MAX_BYTES {
        return Err(TextError::new(
            "rich text exceeds the 64 KiB limit",
            0..text.len(),
        ));
    }
    let parsed = syntax::parse(text);
    if let Some(error) = parsed.errors.into_iter().next() {
        return Err(error);
    }
    Ok(Parsed {
        markup: parsed.markup,
        errors: Vec::new(),
    })
}

pub fn parse_with_snapshot(text: &str, snapshot: &TextSnapshot) -> Result<Document, TextError> {
    evaluate(text, Data::Snapshot(snapshot))
}

fn evaluate(text: &str, data: Data<'_>) -> Result<Document, TextError> {
    let parsed = parse_checked(text)?;
    let mut evaluator = Evaluator::new(text, data);
    let content = evaluator.eval_markup(&parsed.markup, 0)?;
    crate::runtime::render_document(&content.node)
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct SourceChunk {
    clean_start: usize,
    clean_end: usize,
    orig_start: usize,
    orig_end: usize,
    synthetic: bool,
}

/// Maps byte ranges in the `#id`-stripped template source back to valid UTF-8 byte ranges
/// in the original source string (P1-02).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SourceMap {
    chunks: Vec<SourceChunk>,
    orig_len: usize,
}

impl SourceMap {
    fn identity(len: usize) -> Self {
        Self {
            chunks: vec![SourceChunk {
                clean_start: 0,
                clean_end: len,
                orig_start: 0,
                orig_end: len,
                synthetic: false,
            }],
            orig_len: len,
        }
    }

    pub(crate) fn map_range(&self, range: Range<usize>) -> Range<usize> {
        let start = self.map_pos(range.start, false);
        let end = self.map_pos(range.end, true).max(start).min(self.orig_len);
        start..end
    }

    fn map_pos(&self, pos: usize, is_end: bool) -> usize {
        for chunk in &self.chunks {
            if pos >= chunk.clean_start && pos <= chunk.clean_end {
                // At the exact boundary between two chunks, prefer the previous chunk for `end`
                // and the next chunk for `start` when non-empty.
                if !is_end && pos == chunk.clean_end && chunk.clean_start < chunk.clean_end {
                    continue;
                }
                if chunk.synthetic {
                    return if is_end {
                        chunk.orig_end
                    } else {
                        chunk.orig_start
                    };
                }
                return (chunk.orig_start + (pos - chunk.clean_start)).min(chunk.orig_end);
            }
        }
        self.chunks
            .last()
            .map_or(0, |c| c.orig_end)
            .min(self.orig_len)
    }
}

fn expr_needs_boundary_semicolon(expr: &Expr, next_slice: &str, first: u8) -> bool {
    let starts_dot_ident = || {
        first == b'.'
            && next_slice
                .as_bytes()
                .get(1)
                .copied()
                .is_some_and(syntax::is_ident_start)
    };
    match expr {
        Expr::Ident(_) | Expr::FieldAccess { .. } => {
            syntax::is_ident_continue(first)
                || matches!(first, b'(' | b'[' | b';')
                || starts_dot_ident()
        }
        Expr::Bool { .. } | Expr::None { .. } | Expr::Auto { .. } => {
            syntax::is_ident_continue(first) || first == b';' || starts_dot_ident()
        }
        Expr::Int { .. } | Expr::Float { .. } | Expr::Numeric { .. } => {
            first.is_ascii_alphanumeric() || matches!(first, b'_' | b'%' | b'.' | b';')
        }
        Expr::Unary { expr: inner, .. } => expr_needs_boundary_semicolon(inner, next_slice, first),
        Expr::FuncCall { .. } => matches!(first, b'[' | b';') || starts_dot_ident(),
        Expr::Parenthesized { .. } | Expr::ContentBlock { .. } | Expr::Str { .. } => {
            first == b';' || starts_dot_ident()
        }
        Expr::LetBinding {
            init: Some(init), ..
        } => expr_needs_boundary_semicolon(init, next_slice, first),
        Expr::LetBinding { init: None, .. } | Expr::Error { .. } => first == b';',
    }
}

fn needs_boundary_semicolon(prev: Option<&MarkupItem>, next: Option<&MarkupItem>, text: &str) -> bool {
    let Some(MarkupItem::HashExpr {
        semi_range: None,
        expr,
        ..
    }) = prev
    else {
        return false;
    };
    let Some(next_item) = next else {
        return false;
    };
    let next_slice = &text[next_item.range()];
    let Some(&first) = next_slice.as_bytes().first() else {
        return false;
    };
    expr_needs_boundary_semicolon(expr, next_slice, first)
}

/// Extract and strip an optional top-level `#id[key]` (or legacy `#id("key")`)
/// directive from rich text, preserving lexical boundaries (P1-01) and returning a
/// cleaned-to-original UTF-8 byte-offset map (P1-02).
pub(crate) fn extract_text_id(
    text: &str,
) -> Result<(String, Option<crate::template::TextIdSpec>, SourceMap), TextError> {
    if !text.contains("#id") {
        return Ok((text.to_owned(), None, SourceMap::identity(text.len())));
    }
    let parsed = parse_checked(text)?;
    let mut clean = String::with_capacity(text.len());
    let mut chunks: Vec<SourceChunk> = Vec::with_capacity(parsed.markup.items.len());
    let mut found: Option<crate::template::TextIdSpec> = None;

    let items = &parsed.markup.items;
    let mut last_kept: Option<&MarkupItem> = None;

    for (idx, item) in items.iter().enumerate() {
        if let MarkupItem::HashExpr {
            hash_range,
            expr:
                Expr::FuncCall {
                    callee,
                    args,
                    range,
                },
            ..
        } = item
            && matches!(callee.as_ref(), Expr::Ident(ident) if ident.name == "id")
        {
            let full_range = hash_range.start..range.end;
            let (key, _) = parse_id_call(args, text, full_range.clone())?;
            if found.is_some() {
                return Err(TextError::new(
                    "a translatable text literal may contain at most one `#id[key]`",
                    full_range,
                ));
            }
            found = Some(crate::template::TextIdSpec::Explicit(key));
            let next_item = items.get(idx + 1);
            if needs_boundary_semicolon(last_kept, next_item, text) {
                let clean_start = clean.len();
                clean.push(';');
                chunks.push(SourceChunk {
                    clean_start,
                    clean_end: clean.len(),
                    orig_start: hash_range.start,
                    orig_end: item.range().end,
                    synthetic: true,
                });
            }
            continue;
        }
        let item_range = item.range();
        let clean_start = clean.len();
        clean.push_str(&text[item_range.clone()]);
        chunks.push(SourceChunk {
            clean_start,
            clean_end: clean.len(),
            orig_start: item_range.start,
            orig_end: item_range.end,
            synthetic: false,
        });
        last_kept = Some(item);
    }

    if found.is_some() && clean.is_empty() {
        return Err(TextError::new(
            "`#id[key]` cannot mark empty text",
            0..text.len(),
        ));
    }
    Ok((
        clean,
        found,
        SourceMap {
            chunks,
            orig_len: text.len(),
        },
    ))
}

fn parse_id_call(
    args: &syntax::CallArgs,
    source: &str,
    range: Range<usize>,
) -> Result<(String, IdArgKind), TextError> {
    let Some(first) = args.items.first() else {
        return Err(TextError::new(
            "`#id[key]` expects a single key in brackets (e.g. `#id[speaker.hero]`)",
            range,
        ));
    };
    if first.name.is_some() {
        return Err(TextError::new(
            "`#id[key]` expects a single key in brackets (e.g. `#id[speaker.hero]`)",
            range,
        ));
    }
    if args.items.len() > 1 {
        return Err(TextError::new(
            "`#id[key]` expects exactly one argument",
            range,
        ));
    }
    match &first.value {
        Expr::ContentBlock {
            open_range,
            close_range: Some(close_range),
            ..
        } => {
            let key = source.get(open_range.end..close_range.start).ok_or_else(|| {
                TextError::new(
                    "`#id[key]` content block range is out of bounds",
                    range.clone(),
                )
            })?;
            validate_text_id(key, range)?;
            Ok((key.to_owned(), IdArgKind::Content))
        }
        Expr::Str { value, .. } => {
            validate_text_id(value.as_str(), range)?;
            Ok((value.clone(), IdArgKind::Str))
        }
        Expr::Int { .. } => Err(TextError::new(
            "integer `#id(n)` salt has been removed; use an explicit key like `#id[key]`",
            range,
        )),
        Expr::Unary {
            op: UnaryOp::Neg | UnaryOp::Pos,
            expr,
            ..
        } if matches!(expr.as_ref(), Expr::Int { .. }) => Err(TextError::new(
            "integer `#id(n)` salt has been removed; use an explicit key like `#id[key]`",
            range,
        )),
        _ => Err(TextError::new(
            "`#id[key]` expects a key in brackets (e.g. `#id[speaker.hero]`) or a string key",
            range,
        )),
    }
}

/// Statically validate `text` and collect its distinct `#env` field paths.
pub(crate) fn env_paths(text: &str) -> Result<Vec<String>, TextError> {
    let parsed = parse_checked(text)?;
    let mut evaluator = Evaluator::new(
        text,
        Data::Collect {
            paths: Vec::new(),
            seen: HashSet::new(),
        },
    );
    let content = evaluator.eval_markup(&parsed.markup, 0)?;
    // Validate static constraints (such as non-empty ruby base when literal) too.
    validate_collected_ruby(&content.node)?;
    let Data::Collect { paths, .. } = evaluator.data else {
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
    /// Template validation: record distinct paths in source order, bind placeholders.
    Collect {
        paths: Vec<String>,
        seen: HashSet<String>,
    },
    Snapshot(&'a TextSnapshot),
}

struct Evaluator<'a> {
    source: &'a str,
    data: Data<'a>,
    bindings: BTreeMap<String, EvalValue>,
    scope_undo: Vec<Vec<(String, Option<EvalValue>)>>,
    nodes: usize,
    expanded_bytes: usize,
    expanded_nodes: usize,
}

/// `env.a.b` as `a.b`; `None` when `expr` is not a field chain rooted at `env`.
fn env_path(expr: &Expr) -> Option<String> {
    let mut fields = Vec::new();
    let mut current = expr;
    loop {
        match current {
            Expr::FieldAccess { target, field, .. } => {
                fields.push(field.name.as_str());
                current = target;
            }
            Expr::Ident(ident) if ident.name == "env" => break,
            _ => return None,
        }
    }
    fields.reverse();
    Some(fields.join("."))
}

impl<'a> Evaluator<'a> {
    fn new(source: &'a str, data: Data<'a>) -> Self {
        Self {
            source,
            data,
            bindings: library::builtin_bindings(),
            scope_undo: Vec::new(),
            nodes: 0,
            expanded_bytes: 0,
            expanded_nodes: 0,
        }
    }

    fn check(&mut self, range: Range<usize>, depth: usize) -> Result<(), TextError> {
        self.nodes += 1;
        if depth > MAX_DEPTH || self.nodes > MAX_NODES {
            return Err(TextError::new("rich text evaluation limit exceeded", range));
        }
        Ok(())
    }

    fn charge_expansion(
        &mut self,
        bytes: usize,
        nodes: usize,
        range: Range<usize>,
    ) -> Result<(), TextError> {
        self.expanded_bytes = self.expanded_bytes.saturating_add(bytes);
        self.expanded_nodes = self.expanded_nodes.saturating_add(nodes);
        if self.expanded_bytes > MAX_EVAL_BYTES {
            return Err(TextError::new(
                "expanded rich text exceeds the 64 KiB limit",
                range,
            ));
        }
        if self.expanded_nodes > MAX_EVAL_NODES {
            return Err(TextError::new("rich text evaluation limit exceeded", range));
        }
        Ok(())
    }

    fn charge_value(&mut self, val: &EvalValue, range: Range<usize>) -> Result<(), TextError> {
        match val {
            EvalValue::Content(handle) => {
                self.charge_expansion(handle.bytes, handle.nodes, range)
            }
            EvalValue::Str(s) => self.charge_expansion(s.len(), 1, range),
            _ => Ok(()),
        }
    }

    fn insert_scoped_binding(&mut self, name: String, value: EvalValue) {
        let prev = self.bindings.insert(name.clone(), value);
        if let Some(frame) = self.scope_undo.last_mut() {
            frame.push((name, prev));
        }
    }

    fn scalar(&mut self, value: &TextValue, range: Range<usize>) -> Result<EvalValue, TextError> {
        if let TextValue::String(value) = value {
            if value.len() > MAX_BYTES {
                return Err(TextError::new(
                    "text value exceeds the 64 KiB limit",
                    range,
                ));
            }
            self.charge_expansion(value.len(), 1, range)?;
            return Ok(EvalValue::Str(value.clone()));
        }
        Ok(match value {
            TextValue::Int(value) => EvalValue::Int(*value),
            TextValue::Bool(value) => EvalValue::Bool(*value),
            TextValue::Float(value) if value.is_finite() => EvalValue::Float(*value),
            TextValue::String(_) => unreachable!("handled above"),
            TextValue::UInt(value) => match i64::try_from(*value) {
                Ok(value) => EvalValue::Int(value),
                Err(_) => {
                    let text = value.to_string();
                    self.charge_expansion(text.len(), 1, range)?;
                    EvalValue::Str(text)
                }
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

    fn eval_env(&mut self, range: Range<usize>, path: String) -> Result<EvalValue, TextError> {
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
            Data::Collect { paths, seen } => {
                if seen.insert(path.clone()) {
                    paths.push(path);
                }
                return Ok(EvalValue::Placeholder);
            }
            Data::Snapshot(snapshot) => *snapshot,
        };
        let value = snapshot.resolve(&path, range.clone())?;
        self.scalar(value, range)
    }

    fn eval_markup(&mut self, markup: &Markup, depth: usize) -> Result<ContentHandle, TextError> {
        self.scope_undo.push(Vec::new());
        let result = (|| {
            let mut items = Vec::new();
            let mut seq_bytes = 0usize;
            let mut seq_nodes = 1usize;
            for item in &markup.items {
                match item {
                    MarkupItem::Text(range) => {
                        self.check(range.clone(), depth)?;
                        let slice = &self.source[range.clone()];
                        self.charge_expansion(slice.len(), 1, range.clone())?;
                        let handle = ContentHandle::text(slice.to_owned(), range.clone())?;
                        seq_bytes = seq_bytes.saturating_add(handle.bytes);
                        seq_nodes = seq_nodes.saturating_add(handle.nodes);
                        if seq_bytes > MAX_BYTES {
                            return Err(TextError::new(
                                "expanded rich text exceeds the 64 KiB limit",
                                range.clone(),
                            ));
                        }
                        if seq_nodes > MAX_NODES {
                            return Err(TextError::new(
                                "rich text evaluation limit exceeded",
                                range.clone(),
                            ));
                        }
                        items.push(handle);
                    }
                    MarkupItem::Escape { ch, range } => {
                        self.check(range.clone(), depth)?;
                        let s = ch.to_string();
                        self.charge_expansion(s.len(), 1, range.clone())?;
                        let handle = ContentHandle::text(s, range.clone())?;
                        seq_bytes = seq_bytes.saturating_add(handle.bytes);
                        seq_nodes = seq_nodes.saturating_add(handle.nodes);
                        if seq_bytes > MAX_BYTES {
                            return Err(TextError::new(
                                "expanded rich text exceeds the 64 KiB limit",
                                range.clone(),
                            ));
                        }
                        if seq_nodes > MAX_NODES {
                            return Err(TextError::new(
                                "rich text evaluation limit exceeded",
                                range.clone(),
                            ));
                        }
                        items.push(handle);
                    }
                    MarkupItem::HashExpr { expr, .. } => {
                        if matches!(expr, Expr::LetBinding { .. }) {
                            self.eval_expr(expr, depth + 1)?;
                        } else {
                            let range = expr.range();
                            let val = self.eval_expr(expr, depth + 1)?;
                            let handle = library::value_to_content(val, range.clone())?;
                            if !matches!(handle.node.as_ref(), ContentNode::Empty) {
                                seq_bytes = seq_bytes.saturating_add(handle.bytes);
                                seq_nodes = seq_nodes.saturating_add(handle.nodes);
                                if seq_bytes > MAX_BYTES {
                                    return Err(TextError::new(
                                        "expanded rich text exceeds the 64 KiB limit",
                                        range,
                                    ));
                                }
                                if seq_nodes > MAX_NODES {
                                    return Err(TextError::new(
                                        "rich text evaluation limit exceeded",
                                        range,
                                    ));
                                }
                                items.push(handle);
                            }
                        }
                    }
                }
            }
            ContentHandle::sequence(items, 0..0)
        })();
        if let Some(undo) = self.scope_undo.pop() {
            for (name, prev) in undo.into_iter().rev() {
                match prev {
                    Some(v) => {
                        self.bindings.insert(name, v);
                    }
                    None => {
                        self.bindings.remove(&name);
                    }
                }
            }
        }
        result
    }

    fn eval_expr(&mut self, expr: &Expr, depth: usize) -> Result<EvalValue, TextError> {
        let range = expr.range();
        self.check(range.clone(), depth)?;
        Ok(match expr {
            Expr::Str { value, .. } => EvalValue::Str(value.clone()),
            Expr::Int { value, .. } => EvalValue::Int(*value),
            Expr::Float { value, .. } => EvalValue::Float(*value),
            Expr::Numeric { value, unit, .. } => EvalValue::from_numeric(*value, *unit, range)?,
            Expr::Bool { value, .. } => EvalValue::Bool(*value),
            Expr::None { .. } => EvalValue::None,
            Expr::Auto { .. } => EvalValue::Auto,
            Expr::Unary { op, expr: inner, .. } => {
                let sign = if *op == UnaryOp::Neg { -1.0 } else { 1.0 };
                match inner.as_ref() {
                    Expr::Int { value, .. } => {
                        let n = if *op == UnaryOp::Neg {
                            value
                                .checked_neg()
                                .ok_or_else(|| TextError::new("integer literal overflow", range))?
                        } else {
                            *value
                        };
                        EvalValue::Int(n)
                    }
                    Expr::Float { value, .. } => EvalValue::Float(sign * *value),
                    Expr::Numeric { value, unit, .. } => {
                        EvalValue::from_numeric(sign * *value, *unit, range)?
                    }
                    _ => {
                        return Err(TextError::new(
                            "unary `+`/`-` is only allowed on numeric literals",
                            range,
                        ));
                    }
                }
            }
            Expr::FieldAccess { target, field, .. } => {
                if let Some(path) = env_path(expr) {
                    return self.eval_env(range, path);
                }
                let target_val = match target.as_ref() {
                    Expr::Ident(ident) if ident.name == "sym" => {
                        EvalValue::SymModule(codex::SYM, true)
                    }
                    Expr::FieldAccess { .. } | Expr::Ident(_) => {
                        let inner = self.eval_expr(target, depth + 1)?;
                        if !matches!(
                            inner,
                            EvalValue::SymModule(_, _)
                                | EvalValue::Symbol(_)
                                | EvalValue::Placeholder
                        ) {
                            return Err(TextError::new(
                                "text may read data only as `env.path.to.field` or `sym.name`; calls, operators and indices are forbidden",
                                range,
                            ));
                        }
                        if matches!(inner, EvalValue::Placeholder) {
                            return Err(TextError::new(
                                "text may read data only as `env.path.to.field`; calls, operators and indices are forbidden",
                                range,
                            ));
                        }
                        inner
                    }
                    _ => {
                        return Err(TextError::new(
                            "text may read data only as `env.path.to.field` or `sym.name`; calls, operators and indices are forbidden",
                            range,
                        ));
                    }
                };
                library::step_sym_value(target_val, field.name.as_str(), field.range.clone())?
            }
            Expr::Parenthesized { expr: inner, .. } => self.eval_expr(inner, depth + 1)?,
            Expr::ContentBlock { body, .. } => {
                EvalValue::Content(self.eval_markup(body, depth + 1)?)
            }
            Expr::Ident(ident) => {
                if ident.name == "env" {
                    return self.eval_env(range, String::new());
                }
                if ident.name == "sym" {
                    return Err(TextError::new(
                        "`sym` must be followed by a symbol name such as `sym.heart`",
                        range,
                    ));
                }
                let (bytes, nodes) = match self.bindings.get(ident.name.as_str()) {
                    Some(EvalValue::Content(handle)) => (handle.bytes, handle.nodes),
                    Some(EvalValue::Str(s)) => (s.len(), 1),
                    Some(_) => (0, 0),
                    None => {
                        return Err(TextError::new(
                            format!("unknown text constant `{}`", ident.name),
                            range,
                        ));
                    }
                };
                if bytes > 0 || nodes > 0 {
                    self.charge_expansion(bytes, nodes, range)?;
                }
                self.bindings
                    .get(ident.name.as_str())
                    .cloned()
                    .expect("checked binding exists")
            }
            Expr::LetBinding { name, init, .. } => {
                let Some(name) = name else {
                    return Err(TextError::new(
                        "only simple text constants are allowed; functions and destructuring are disabled",
                        range,
                    ));
                };
                if syntax::is_reserved_keyword(&name.name) {
                    return Err(TextError::new(
                        format!("cannot bind reserved keyword `{}`", name.name),
                        name.range.clone(),
                    ));
                }
                if name.name == "env" {
                    return Err(TextError::new(
                        "`env` is reserved for captured text values",
                        range,
                    ));
                }
                if name.name == "sym" || library::is_func(&name.name) {
                    return Err(TextError::new(
                        "text library functions cannot be shadowed",
                        range,
                    ));
                }
                let Some(init) = init else {
                    return Err(TextError::new(
                        "text constants require an initializer",
                        range,
                    ));
                };
                let evaluated = self.eval_expr(init, depth + 1)?;
                self.insert_scoped_binding(name.name.clone(), evaluated);
                EvalValue::None
            }
            Expr::FuncCall { callee, args, .. } => {
                let Expr::Ident(ident) = callee.as_ref() else {
                    return Err(TextError::new(
                        "only calls to the Hiraku text library are allowed",
                        range,
                    ));
                };
                let name = ident.name.as_str();
                if name == "id" {
                    if matches!(self.data, Data::Collect { .. }) {
                        return Err(TextError::new(
                            "`#id[key]` must appear at the top level of a translatable string literal",
                            range,
                        ));
                    }
                    parse_id_call(args, self.source, range)?;
                    return Ok(EvalValue::Content(ContentHandle::empty()));
                }
                if !library::is_func(name) {
                    return Err(TextError::new(
                        format!(
                            "unknown Hiraku text function `{name}`; the Typst standard library is disabled"
                        ),
                        range,
                    ));
                }
                let mut evaluated_args = Vec::with_capacity(args.items.len());
                for arg in &args.items {
                    let val_range = arg.value.range();
                    let val = self.eval_expr(&arg.value, depth + 1)?;
                    let named = match &arg.name {
                        Some(arg_ident) => {
                            if !syntax::is_ident(&arg_ident.name) {
                                return Err(TextError::new(
                                    format!("invalid argument name `{}`", arg_ident.name),
                                    arg_ident.range.clone(),
                                ));
                            }
                            Some((arg_ident.name.clone(), arg_ident.range.clone()))
                        }
                        None => None,
                    };
                    evaluated_args.push(EvaluatedArg {
                        name: named,
                        value: val,
                        range: val_range,
                    });
                }
                let result = library::call_builtin(name, CallArgs::new(range.clone(), evaluated_args))?;
                self.charge_value(&result, range)?;
                result
            }
            Expr::Error { .. } => {
                return Err(TextError::new("invalid rich text expression", range));
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU16;

    use crate::TextStyle;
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
    fn disabled_implicit_punctuation_stays_plain_literal_text() {
        for literal_case in [
            "$50",
            "$50 to $100",
            "$a + b$",
            "*sigh*",
            "20**年",
            "***",
            "T_T",
            "___",
            "snake_case_name",
            "- item",
            "+ item",
            "01. item",
            "1. item",
            "/ term: definition",
            "= heading",
            "= 100",
            "== subheading",
            "@Alice",
            "contact@example.com",
            "<Player>",
            "`raw`",
            "Code: `*not bold*`!",
            "http://example.com",
            "https://hiraku.dev/docs//v0.5",
            "a // not a comment",
            "a /* not a comment */ b",
            "a--b --- c... d~e",
            "\"straight\" 'quotes'",
            "[System] Game saved.",
            "C:\\Users\\Alice",
        ] {
            let doc = parse(literal_case).unwrap_or_else(|e| {
                panic!("expected plain literal parse for {literal_case:?}, got error: {e}")
            });
            assert_eq!(doc.text, literal_case, "text mismatch for {literal_case:?}");
            assert!(
                doc.styles.iter().all(|s| *s == TextStyle::default()),
                "unexpected styles for {literal_case:?}"
            );
        }
    }

    #[test]
    fn markup_escapes_and_nested_brackets_work() {
        assert_eq!(parse(r"\#not_a_call").unwrap().text, "#not_a_call");
        assert_eq!(parse(r"\\").unwrap().text, "\\");
        assert_eq!(parse(r"\[ok\]").unwrap().text, "[ok]");
        assert_eq!(parse(r"\u{2665}\u{1F600}").unwrap().text, "♥😀");
        assert_eq!(parse(r"\*literal\* \_ok\_").unwrap().text, "*literal* _ok_");

        // Nested literal `[...]` and escaped `\]` inside a content block:
        let nested = parse("#strong[[System] Ready]").unwrap();
        assert_eq!(nested.text, "[System] Ready");
        assert!(nested.styles.iter().all(|s| s.bold));

        let escaped_close = parse(r"#b[a\]b]").unwrap();
        assert_eq!(escaped_close.text, "a]b");
        assert!(escaped_close.styles.iter().all(|s| s.bold));

        // Invalid unicode escapes must fail with an error.
        for bad in [r"\u{}", r"\u{zzzz}", r"\u{110000}", r"\u{2665"] {
            assert!(parse(bad).is_err(), "expected error for {bad:?}");
        }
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

        let zero_padded = parse("01. #strong[夏日重现]").expect("zero-padded enum item");
        assert_eq!(zero_padded.text, "01. 夏日重现");
        assert!(!zero_padded.styles[0].bold);
        assert!(!zero_padded.styles[3].bold);
        assert!(zero_padded.styles[4].bold);
        assert!(zero_padded.styles[7].bold);

        let nested_strong = parse("#strong[- nested]").expect("nested list inside strong");
        assert_eq!(nested_strong.text, "- nested");
        assert!(nested_strong.styles.iter().all(|s| s.bold));

        let term = parse("/ #b[HP]: #color(green)[100] / 100").expect("term item");
        assert_eq!(term.text, "/ HP: 100 / 100");
        assert!(!term.styles[0].bold);
        assert!(term.styles[2].bold);
        assert!(term.styles[3].bold);
        assert!(!term.styles[4].bold);
        assert_eq!(term.styles[6].color, Some([0x2e, 0xcc, 0x40, 0xff]));
    }

    #[test]
    fn bold_and_italic_short_aliases_and_code_comments_work() {
        let doc = parse("#b[Bold] #i[Italic] #strong[S] #emph[E]").expect("b/i aliases");
        assert_eq!(doc.text, "Bold Italic S E");
        assert!(doc.styles[0].bold && !doc.styles[0].italic);
        assert!(doc.styles[5].italic && !doc.styles[5].bold);
        assert!(doc.styles[12].bold);
        assert!(doc.styles[14].italic);

        let with_comments = parse(
            "#text(/* accent */ fill: red, // size\n size: 1.5em)[Alert]",
        )
        .expect("code comments inside arg list");
        assert_eq!(with_comments.text, "Alert");
        assert_eq!(with_comments.styles[0].color, Some([0xff, 0x41, 0x36, 0xff]));
        assert_eq!(
            with_comments.styles[0].size_scale_permille,
            NonZeroU16::new(1500)
        );
    }

    #[test]
    fn explicit_list_and_enum_functions_render_items_with_styles_and_ruby() {
        let list_doc = parse(
            r#"#list([#strong[Sword]], [#ruby("ぽーしょん")[Potion]], marker: "▸ ", indent: "  ")"#,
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
            r#"#enum([第一章], [#b[第二章]], start: 9, numbering: "01.", indent: "> ")"#,
        )
        .expect("explicit zero-padded enum");
        assert_eq!(enum_doc.text, "> 09. 第一章\n> 10. 第二章");
        assert!(enum_doc.styles.last().unwrap().bold);
    }

    #[test]
    fn curated_typst_tier1_symbols_colors_and_case_work() {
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

        let case_doc = parse(r#"#upper[#strong[hello] #ruby("わーるど")[world]] #lower("LOUD")"#)
            .expect("case transforms");
        assert_eq!(case_doc.text, "HELLO WORLD loud");
        assert!(case_doc.styles[0].bold);
        assert_eq!(case_doc.ruby[0].reading, "わーるど");

        // `#let` constants + `#sym.*` modifiers + trailing sentence punctuation:
        let let_doc = parse("#let s = sym.heart;#s.stroked.").expect("let sym modifier");
        assert_eq!(let_doc.text, "♡.");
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
    fn env_paths_with_trailing_sentence_punctuation_parse_cleanly() {
        let mut snap = TextSnapshot::default();
        snap.values.insert(
            "player.name".into(),
            std::sync::Arc::new(TextValue::String("Alice".into())),
        );
        let doc = parse_with_snapshot("Hello #env.player.name. Welcome!", &snap)
            .expect("trailing period");
        assert_eq!(doc.text, "Hello Alice. Welcome!");

        let cjk = parse_with_snapshot("こんにちは#env.player.nameさん", &snap)
            .expect("adjacent cjk");
        assert_eq!(cjk.text, "こんにちはAliceさん");
    }

    #[test]
    fn errors_report_original_utf8_byte_offsets_and_syntax_recovery_is_safe() {
        let source = "漢字 #image(\"x\")";
        let error = parse(source).expect_err("disabled function");
        assert!(source.is_char_boundary(error.range.start));
        assert_eq!(&source[error.range], "image(\"x\")");

        for invalid in [
            "#",
            "# ",
            "#strong[unclosed",
            "#color(\"#ff0000\"",
            "#ruby(\"unterminated",
            "#let x",
            "#let f(a) = a",
            "#let (a, b) = 1",
            "#()",
            "#(1 + 2)",
            "#{a}",
            "#list(..items)",
            "#text(size: 12px)[x]",
            "#text(/* unclosed comment",
            "#text([a][b])",
            "#text(a + b)",
            "#text(size: 1.2em, @@@)",
            "#-",
        ] {
            let err = parse(invalid).expect_err(invalid);
            assert!(invalid.is_char_boundary(err.range.start), "{invalid:?}");
            assert!(invalid.is_char_boundary(err.range.end), "{invalid:?}");
            // Syntax layer must never panic and must produce recoverable trees.
            let recovered = syntax::parse(invalid);
            assert!(!recovered.errors.is_empty(), "{invalid:?}");
        }

        // Deeply nested malformed inputs must terminate cleanly via depth limit without hanging.
        for deep in [
            "#strong[".repeat(100),
            "#(".repeat(100),
            "#text(".repeat(100),
        ] {
            assert!(parse(&deep).is_err());
            let _ = crate::editor::highlight_template(&deep);
        }
    }

    #[test]
    fn regression_p0_02_let_exponential_content_expansion_is_bounded() {
        let mut source = String::from("#let x=h(65536);");
        source.push_str(&"#let x=[#x#x];".repeat(16));
        source.push_str("#x");
        assert!(parse(&source).is_err());
        assert!(crate::template::Template::parse(&source).is_err());

        // Small text doubled exponentially also hits node/byte limit cleanly.
        let mut small = String::from("#let x=[a];");
        small.push_str(&"#let x=[#x#x];".repeat(20));
        small.push_str("#x");
        assert!(parse(&small).is_err());
    }

    #[test]
    fn regression_p1_03_reserved_keywords_rejected_in_let() {
        for bad in [
            "#let true=7;#true",
            "#let false=0;#false",
            "#let none=\"visible\";#none",
            "#let auto=1;#auto",
            "#let let=1;",
        ] {
            assert!(parse(bad).is_err(), "must reject reserved binding in {bad:?}");
            assert!(
                crate::template::Template::parse(bad).is_err(),
                "template must reject reserved binding in {bad:?}"
            );
        }
    }

    #[test]
    fn regression_r2_p0_01a_list_and_enum_prefix_expansion_is_bounded() {
        // Exact reproducer A: list marker prefix duplication.
        let list_source = format!(
            "#list(marker: \"{}\", {})",
            "x".repeat(32_000),
            "0,".repeat(16_000),
        );
        assert!(parse(&list_source).is_err());

        // Enum numbering prefix duplication.
        let enum_source = format!(
            "#enum(numbering: \"{}1.\", {})",
            "x".repeat(32_000),
            "0,".repeat(16_000),
        );
        assert!(parse(&enum_source).is_err());

        // Oversized indent + marker/numbering rejected before formatting.
        let huge_list = format!(
            "#list(indent: \"{}\", marker: \"{}\", 0)",
            "x".repeat(32_768),
            "y".repeat(32_768),
        );
        assert!(parse(&huge_list).is_err());

        let huge_enum = format!(
            "#enum(indent: \"{}\", numbering: \"{}\", 0)",
            "x".repeat(32_768),
            "y".repeat(32_768),
        );
        assert!(parse(&huge_enum).is_err());
    }

    #[test]
    fn regression_r2_p0_01b_snapshot_env_argument_accumulation_is_bounded() {
        // Exact reproducer B: snapshot `env.x` repeated 8,000 times with a 64 KiB string.
        let source = format!("#list({})", "env.x,".repeat(8_000));
        let mut snap = TextSnapshot::default();
        snap.values.insert(
            "x".into(),
            std::sync::Arc::new(TextValue::String("a".repeat(65_536))),
        );
        assert!(parse_with_snapshot(&source, &snap).is_err());

        // Repeated `#let` binding referencing a large snapshot string or literal string.
        let let_env = format!("#let s = env.x;#list({})", "s,".repeat(8_000));
        assert!(parse_with_snapshot(&let_env, &snap).is_err());

        let let_lit = format!("#let s = \"{}\";#list({})", "a".repeat(40_000), "s,".repeat(1_000));
        assert!(parse(&let_lit).is_err());
    }

    #[test]
    fn regression_r2_p0_01c_ruby_reading_amplification_is_bounded() {
        // Exact reproducer C: ruby reading repeated via `#let`.
        let source = format!(
            "#let x=ruby(\"{}\")[a];{}",
            "r".repeat(48_000),
            "#x".repeat(8_000),
        );
        assert!(parse(&source).is_err());
        assert!(crate::template::Template::parse(&source).is_err());

        // Owned font family metadata is also accounted for in content bytes.
        let family_source = format!(
            "#let x=family(\"{}\")[a];#x#x",
            "f".repeat(48_000),
        );
        assert!(parse(&family_source).is_err());

        // Direct runtime renderer enforces the byte budget on ruby reading copies before cloning.
        let ruby_node = std::sync::Arc::new(ContentNode::Ruby {
            reading: "r".repeat(48_000),
            body: std::sync::Arc::new(ContentNode::Text("a".into())),
            range: 0..0,
        });
        let seq = ContentNode::Sequence(vec![ruby_node.clone(), ruby_node]);
        assert!(crate::runtime::render_document(&seq).is_err());
    }

    #[test]
    fn regression_r2_p1_02_argument_extraction_and_env_dedup_are_linear() {
        // Exact reproducer: 16,000 positional arguments in `#list(...)`.
        let start = std::time::Instant::now();
        let source = format!("#list({})", "0,".repeat(16_000));
        let _ = parse(&source);
        assert!(
            start.elapsed() < std::time::Duration::from_secs(2),
            "positional argument extraction took too long: {:?}",
            start.elapsed()
        );

        // Repeated named arguments must also extract in linear time.
        let start_named = std::time::Instant::now();
        let named_source = format!("#list({}0)", "marker: \"a\",".repeat(3_000));
        assert_eq!(parse(&named_source).expect("repeated named args").text, "a0");
        assert!(
            start_named.elapsed() < std::time::Duration::from_secs(2),
            "named argument extraction took too long: {:?}",
            start_named.elapsed()
        );

        // Distinct env-path collection preserves order and runs in linear time.
        let start_env = std::time::Instant::now();
        let mut env_src = String::new();
        for i in 0..2_000 {
            use std::fmt::Write;
            write!(env_src, "#env.p{i} ").unwrap();
        }
        env_src.push_str("#env.p0 #env.p1999");
        let tpl = crate::template::Template::parse(&env_src).expect("many env paths");
        let collected: Vec<&str> = tpl.env_paths().collect();
        assert_eq!(collected.len(), 2_000);
        assert_eq!(collected[0], "p0");
        assert_eq!(collected[1_999], "p1999");
        assert!(
            start_env.elapsed() < std::time::Duration::from_secs(2),
            "env path collection took too long: {:?}",
            start_env.elapsed()
        );
    }
}
