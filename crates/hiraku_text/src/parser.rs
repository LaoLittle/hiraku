use std::{collections::BTreeSet, ops::Range};
use typst_library::foundations::{Binding, Scope, Value};
use typst_syntax::{
    Source,
    ast::{self, AstNode, Expr},
};

use crate::{
    Document, TextError, library,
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
    let mut lowerer = Lowerer::new(&source, data);
    let (code, mappings) = lowerer.markup(source.root().cast().expect("markup"), 0)?;
    crate::runtime::evaluate(code, lowerer.scope, &mappings)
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
/// directive from rich text.
pub(crate) fn extract_text_id(
    text: &str,
) -> Result<(String, Option<crate::template::TextIdSpec>), TextError> {
    if !text.contains("#id") {
        return Ok((text.to_owned(), None));
    }
    let source = source(text)?;
    let children: Vec<_> = source.root().children().collect();
    let mut clean = String::with_capacity(text.len());
    let mut found: Option<crate::template::TextIdSpec> = None;
    let mut cursor = 0usize;
    let mut index = 0usize;
    while index < children.len() {
        let node = children[index];
        let len = node.len();
        if node.kind() == typst_syntax::SyntaxKind::Hash
            && index + 1 < children.len()
            && let Some(Expr::FuncCall(call)) = children[index + 1].cast::<Expr>()
            && matches!(call.callee(), Expr::Ident(ident) if ident.get() == "id")
        {
            let call_node = children[index + 1];
            let call_end = cursor + len + call_node.len();
            let (key, _) = parse_id_call(call, &source, cursor..call_end)?;
            if found.is_some() {
                return Err(TextError::new(
                    "a translatable text literal may contain at most one `#id[key]`",
                    cursor..call_end,
                ));
            }
            found = Some(crate::template::TextIdSpec::Explicit(key));
            cursor = call_end;
            index += 2;
            if index < children.len()
                && children[index].kind() == typst_syntax::SyntaxKind::Semicolon
            {
                cursor += children[index].len();
                index += 1;
            }
            continue;
        }
        clean.push_str(&text[cursor..cursor + len]);
        cursor += len;
        index += 1;
    }
    if found.is_some() && clean.is_empty() {
        return Err(TextError::new(
            "`#id[key]` cannot mark empty text",
            0..text.len(),
        ));
    }
    Ok((clean, found))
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
    let mut lowerer = Lowerer::new(&source, Data::Collect(Vec::new()));
    lowerer.markup(source.root().cast().expect("markup"), 0)?;
    let Data::Collect(paths) = lowerer.data else {
        unreachable!("collecting lowerer keeps its mode")
    };
    Ok(paths)
}

/// Where `env.path` reads come from.
enum Data<'a> {
    /// Rendered rich text: `env` is unavailable.
    Plain,
    /// Template validation: record paths, bind placeholders.
    Collect(Vec<String>),
    Snapshot(&'a TextSnapshot),
}

struct Lowerer<'a> {
    source: &'a Source,
    data: Data<'a>,
    scope: Scope,
    constants: BTreeSet<String>,
    nodes: usize,
    bindings: usize,
    prefix: String,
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

impl<'a> Lowerer<'a> {
    fn new(source: &'a Source, data: Data<'a>) -> Self {
        let text = source.text();
        let mut prefix = "__hiraku_data_".to_owned();
        while text.contains(&prefix) {
            prefix.push('_');
        }
        Self {
            source,
            data,
            scope: library::SCOPE.clone(),
            constants: BTreeSet::from(["br".to_owned()]),
            nodes: 0,
            bindings: 0,
            prefix,
        }
    }

    fn range(&self, expr: Expr<'_>) -> Range<usize> {
        self.source
            .find(expr.span())
            .map(|node| node.range())
            .unwrap_or(0..0)
    }

    fn error(&self, expr: Expr<'_>, message: impl Into<String>) -> TextError {
        TextError::new(message, self.range(expr))
    }

    fn bind(&mut self, value: Value) -> String {
        let name = format!("{}{}", self.prefix, self.bindings);
        self.bindings += 1;
        self.scope
            .bind(name.clone().into(), Binding::detached(value));
        name
    }

    fn scalar(&mut self, value: &TextValue, range: Range<usize>) -> Result<String, TextError> {
        if let TextValue::String(value) = value
            && value.len() > MAX_BYTES
        {
            return Err(TextError::new(
                "text value exceeds the 64 KiB limit",
                range,
            ));
        }
        let native = match value {
            TextValue::Int(value) => Value::Int(*value),
            TextValue::Bool(value) => Value::Bool(*value),
            TextValue::Float(value) if value.is_finite() => Value::Float((*value).into()),
            TextValue::String(value) => Value::Str(value.as_str().into()),
            TextValue::UInt(value) => match i64::try_from(*value) {
                Ok(value) => Value::Int(value),
                Err(_) => Value::Str(value.to_string().into()),
            },
            TextValue::Null => return Err(TextError::new("text value is null", range)),
            _ => {
                return Err(TextError::new(
                    "text value must be a finite scalar",
                    range,
                ));
            }
        };
        Ok(self.bind(native))
    }

    fn env(&mut self, expr: Expr<'_>, path: String) -> Result<String, TextError> {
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
                return Ok(self.bind(Value::Str("".into())));
            }
            Data::Snapshot(snapshot) => *snapshot,
        };
        let value = snapshot.resolve(&path, range.clone())?;
        self.scalar(value, range)
    }

    fn markup(
        &mut self,
        markup: ast::Markup<'_>,
        depth: usize,
    ) -> Result<(String, Vec<(Range<usize>, Range<usize>)>), TextError> {
        let saved = self.constants.clone();
        let mut output = String::new();
        let mut mappings = Vec::new();
        for expr in markup.exprs() {
            let range = self.range(expr);
            let start = output.len();
            let code = if matches!(expr, Expr::Text(_)) {
                self.check(expr, depth)?;
                let value = self.bind(Value::Str(self.source.text()[range.clone()].into()));
                format!("#text({value});")
            } else {
                let code = self.expr(expr, depth + 1)?;
                if matches!(expr, Expr::LetBinding(_)) {
                    format!("#{code};")
                } else {
                    format!("#text({code});")
                }
            };
            output.push_str(&code);
            mappings.push((start..output.len(), range));
        }
        self.constants = saved;
        Ok((output, mappings))
    }

    fn check(&mut self, expr: Expr<'_>, depth: usize) -> Result<(), TextError> {
        self.nodes += 1;
        if depth > MAX_DEPTH || self.nodes > MAX_NODES {
            return Err(self.error(expr, "rich text evaluation limit exceeded"));
        }
        Ok(())
    }

    fn expr(&mut self, expr: Expr<'_>, depth: usize) -> Result<String, TextError> {
        self.check(expr, depth)?;
        Ok(match expr {
            Expr::Text(value) => self.bind(Value::Str(value.get().as_str().into())),
            Expr::Space(value) => {
                self.bind(Value::Str(value.to_untyped().leaf_text().as_str().into()))
            }
            Expr::Shorthand(value) => {
                self.bind(Value::Str(value.to_untyped().leaf_text().as_str().into()))
            }
            Expr::SmartQuote(value) => {
                self.bind(Value::Str(value.to_untyped().leaf_text().as_str().into()))
            }
            Expr::Parbreak(value) => {
                self.bind(Value::Str(value.to_untyped().leaf_text().as_str().into()))
            }
            Expr::ListItem(value)
                if value
                    .body()
                    .exprs()
                    .all(|expr| matches!(expr, Expr::Space(_))) =>
            {
                let range = self.range(expr);
                self.bind(Value::Str(self.source.text()[range].into()))
            }
            Expr::Linebreak(_) => "linebreak()".into(),
            Expr::Escape(value) => self.bind(Value::Str(value.get().to_string().into())),
            Expr::Str(value) => self.bind(Value::Str(value.get().as_str().into())),
            Expr::Int(value) => self.bind(Value::Int(value.get())),
            Expr::Float(value) => self.bind(Value::Float(value.get().into())),
            Expr::Bool(value) => self.bind(Value::Bool(value.get())),
            Expr::FieldAccess(_) => {
                let path = env_path(expr).ok_or_else(|| {
                    self.error(
                        expr,
                        "text may read data only as `env.path.to.field`; calls, operators and indices are forbidden",
                    )
                })?;
                self.env(expr, path)?
            }
            // `#(env.name)です` ends a field path before adjacent identifier text.
            Expr::Parenthesized(inner) if matches!(inner.expr(), Expr::FieldAccess(_)) => {
                self.expr(inner.expr(), depth + 1)?
            }
            Expr::ContentBlock(value) => format!("[{}]", self.markup(value.body(), depth + 1)?.0),
            Expr::Strong(value) => format!("strong[{}]", self.markup(value.body(), depth + 1)?.0),
            Expr::Emph(value) => format!("emph[{}]", self.markup(value.body(), depth + 1)?.0),
            Expr::Ident(value) => {
                let name = value.get();
                if name == "env" {
                    return self.env(expr, String::new());
                }
                if !self.constants.contains(name.as_str()) {
                    return Err(self.error(expr, format!("unknown text constant `{name}`")));
                }
                name.to_string()
            }
            Expr::LetBinding(value) => {
                let ast::LetBindingKind::Normal(ast::Pattern::Normal(Expr::Ident(name))) =
                    value.kind()
                else {
                    return Err(self.error(expr, "only simple text constants are allowed; functions and destructuring are disabled"));
                };
                let name = name.get().to_string();
                if name == "env" {
                    return Err(self.error(expr, "`env` is reserved for captured text values"));
                }
                if library::contains(&name) && name != "br" {
                    return Err(self.error(expr, "text library functions cannot be shadowed"));
                }
                let init = value
                    .init()
                    .ok_or_else(|| self.error(expr, "text constants require an initializer"))?;
                let init = self.expr(init, depth + 1)?;
                self.constants.insert(name.clone());
                format!("let {name} = {init}")
            }
            Expr::FuncCall(call) => {
                let Expr::Ident(name) = call.callee() else {
                    return Err(
                        self.error(expr, "only calls to the Hiraku text library are allowed")
                    );
                };
                let name = name.get();
                if name == "id" {
                    if matches!(self.data, Data::Collect(_)) {
                        return Err(self.error(
                            expr,
                            "`#id[key]` must appear at the top level of a translatable string literal",
                        ));
                    }
                    let (key, kind) = parse_id_call(call, self.source, self.range(expr))?;
                    let binding = self.bind(Value::Str(key.into()));
                    return Ok(match kind {
                        IdArgKind::Content => format!("id([#text({binding});])"),
                        IdArgKind::Str => format!("id({binding})"),
                    });
                }
                if !library::contains(name.as_str()) || name == "br" {
                    return Err(self.error(expr, format!("unknown Hiraku text function `{name}`; the Typst standard library is disabled")));
                }
                let mut args = Vec::new();
                for arg in call.args().items() {
                    let ast::Arg::Pos(arg) = arg else {
                        return Err(
                            self.error(expr, "named and spread text arguments are disabled")
                        );
                    };
                    args.push(self.expr(arg, depth + 1)?);
                }
                format!("{name}({})", args.join(","))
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
        assert!(parse("- Alice").is_err());
    }

    #[test]
    fn errors_report_original_utf8_byte_offsets() {
        let source = "漢字 #image(\"x\")";
        let error = parse(source).expect_err("disabled function");
        assert!(source.is_char_boundary(error.range.start));
        assert_eq!(&source[error.range], "image(\"x\")");
    }
}
