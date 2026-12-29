//! Dedicated, lossless `#`-only rich-text subset parser (`hiraku_typst`) for Hiraku.
//!
//! Design rules:
//! - In markup mode, ONLY `#` (entering code mode), `\` (escapes: `\#`, `\\`, `\[`, `\]`,
//!   `\u{...}`, and ASCII punctuation escapes), and `]` (closing a `[...]` content block)
//!   are active.
//! - All implicit punctuation-triggered Typst markup is disabled: `$`, `*`, `_`, `- `, `+ `,
//!   `01. `, `/ term:`, `= `, `@ref`, `<label>`, `` `raw` ``, `//`, `/* ... */`, shorthands
//!   (`--`, `---`, `...`, `~`), and smart quotes are plain literal text in markup mode.
//! - Every AST node and delimiter carries exact UTF-8 byte ranges in the original source.
//! - Parsing always recovers from syntax errors and collects them in [`Parsed::errors`],
//!   allowing [`crate::editor`] highlighting/completion/hover to work on incomplete input.

use std::ops::Range;

use crate::TextError;

const MAX_DEPTH: usize = 64;
const MAX_NODES: usize = 16 * 1024;
const MAX_ERRORS: usize = 256;

pub(crate) fn is_reserved_keyword(name: &str) -> bool {
    matches!(name, "true" | "false" | "none" | "auto" | "let")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unit {
    Em,
    Percent,
    Deg,
    Rad,
    Pt,
    Mm,
    Cm,
    In,
    Fr,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UnaryOp {
    Pos,
    Neg,
}

#[derive(Clone, Debug)]
pub(crate) struct Ident {
    pub name: String,
    pub range: Range<usize>,
}

#[derive(Clone, Debug)]
pub(crate) struct Arg {
    pub name: Option<Ident>,
    pub colon_range: Option<Range<usize>>,
    pub value: Expr,
}

#[derive(Clone, Debug)]
pub(crate) struct CallArgs {
    /// Delimiter ranges `(`, `)`, `,` for lossless editor highlighting.
    pub delim_ranges: Vec<Range<usize>>,
    pub items: Vec<Arg>,
}

#[derive(Clone, Debug)]
pub(crate) struct Markup {
    pub items: Vec<MarkupItem>,
}

#[derive(Clone, Debug)]
pub(crate) enum MarkupItem {
    /// Verbatim slice of literal source text (`&source[range]`).
    Text(Range<usize>),
    /// Backslash escape (`\#`, `\\`, `\[`, `\]`, `\u{...}`, or `\punct`).
    Escape { ch: char, range: Range<usize> },
    /// `#`-introduced code expression with an optional trailing `;` terminator.
    HashExpr {
        hash_range: Range<usize>,
        expr: Expr,
        semi_range: Option<Range<usize>>,
    },
}

impl MarkupItem {
    pub(crate) fn range(&self) -> Range<usize> {
        match self {
            Self::Text(r) => r.clone(),
            Self::Escape { range, .. } => range.clone(),
            Self::HashExpr {
                hash_range,
                expr,
                semi_range,
            } => {
                let end = semi_range
                    .as_ref()
                    .map_or_else(|| expr.range().end, |r| r.end);
                hash_range.start..end
            }
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum Expr {
    Ident(Ident),
    Bool {
        value: bool,
        range: Range<usize>,
    },
    None {
        range: Range<usize>,
    },
    Auto {
        range: Range<usize>,
    },
    Int {
        value: i64,
        range: Range<usize>,
    },
    Float {
        value: f64,
        range: Range<usize>,
    },
    Numeric {
        value: f64,
        unit: Unit,
        range: Range<usize>,
    },
    Str {
        value: String,
        range: Range<usize>,
    },
    Unary {
        op: UnaryOp,
        expr: Box<Expr>,
        range: Range<usize>,
    },
    FieldAccess {
        target: Box<Expr>,
        field: Ident,
        range: Range<usize>,
    },
    Parenthesized {
        open_range: Range<usize>,
        expr: Box<Expr>,
        close_range: Option<Range<usize>>,
        range: Range<usize>,
    },
    ContentBlock {
        open_range: Range<usize>,
        body: Markup,
        close_range: Option<Range<usize>>,
        range: Range<usize>,
    },
    FuncCall {
        callee: Box<Expr>,
        args: CallArgs,
        range: Range<usize>,
    },
    LetBinding {
        let_range: Range<usize>,
        name: Option<Ident>,
        init: Option<Box<Expr>>,
        range: Range<usize>,
    },
    Error {
        range: Range<usize>,
    },
}

impl Expr {
    pub(crate) fn range(&self) -> Range<usize> {
        match self {
            Self::Ident(id) => id.range.clone(),
            Self::Bool { range, .. }
            | Self::None { range }
            | Self::Auto { range }
            | Self::Int { range, .. }
            | Self::Float { range, .. }
            | Self::Numeric { range, .. }
            | Self::Str { range, .. }
            | Self::Unary { range, .. }
            | Self::FieldAccess { range, .. }
            | Self::Parenthesized { range, .. }
            | Self::ContentBlock { range, .. }
            | Self::FuncCall { range, .. }
            | Self::LetBinding { range, .. }
            | Self::Error { range } => range.clone(),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Parsed {
    pub markup: Markup,
    pub errors: Vec<TextError>,
}

pub(crate) fn parse(source: &str) -> Parsed {
    let mut parser = Parser {
        src: source,
        bytes: source.as_bytes(),
        pos: 0,
        nodes: 0,
        node_limit_hit: false,
        errors: Vec::new(),
    };
    let (markup, _) = parser.parse_markup(false, 0);
    Parsed {
        markup,
        errors: parser.errors,
    }
}

pub(crate) fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

pub(crate) fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

pub(crate) fn is_ident(s: &str) -> bool {
    let mut bytes = s.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    is_ident_start(first) && bytes.all(is_ident_continue)
}

struct Parser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    nodes: usize,
    node_limit_hit: bool,
    errors: Vec<TextError>,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<u8> {
        self.bytes.get(self.pos + offset).copied()
    }

    fn error(&mut self, message: impl Into<String>, range: Range<usize>) {
        if self.errors.len() < MAX_ERRORS {
            self.errors.push(TextError::new(message, range));
        }
    }

    fn bump_node(&mut self, range: Range<usize>) -> bool {
        self.nodes += 1;
        if self.nodes > MAX_NODES {
            if !self.node_limit_hit {
                self.node_limit_hit = true;
                self.error("rich text nesting limit exceeded", range);
            }
            return false;
        }
        true
    }

    fn skip_to_matching_rparen(&mut self) {
        let mut paren_depth = 0usize;
        while let Some(b) = self.peek() {
            match b {
                b'(' => {
                    paren_depth += 1;
                    self.pos += 1;
                }
                b')' => {
                    if paren_depth == 0 {
                        self.pos += 1;
                        return;
                    }
                    paren_depth -= 1;
                    self.pos += 1;
                }
                b'"' => {
                    self.pos += 1;
                    while let Some(sb) = self.peek() {
                        if sb == b'\\' {
                            self.pos += 1;
                            let _ = self.advance_char();
                        } else if sb == b'"' {
                            self.pos += 1;
                            break;
                        } else {
                            let _ = self.advance_char();
                        }
                    }
                }
                b'/' if self.peek_at(1) == Some(b'/') || self.peek_at(1) == Some(b'*') => {
                    self.skip_code_ws();
                }
                _ => {
                    let _ = self.advance_char();
                }
            }
        }
    }

    fn skip_one_token_or_char(&mut self) {
        let Some(b) = self.peek() else {
            return;
        };
        if is_ident_start(b) {
            self.pos += 1;
            while self.peek().is_some_and(is_ident_continue) {
                self.pos += 1;
            }
        } else if b.is_ascii_digit() {
            self.pos += 1;
            while self
                .peek()
                .is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_'))
            {
                self.pos += 1;
            }
        } else if b == b'"' {
            self.pos += 1;
            while let Some(sb) = self.peek() {
                if sb == b'\\' {
                    self.pos += 1;
                    let _ = self.advance_char();
                } else if sb == b'"' {
                    self.pos += 1;
                    break;
                } else {
                    let _ = self.advance_char();
                }
            }
        } else {
            let _ = self.advance_char();
        }
    }

    /// Zero-allocation lookahead checking whether `self.pos` starts a named argument `ident :`.
    fn is_named_arg_ahead(&self) -> bool {
        let mut scan = self.pos;
        if !self.bytes.get(scan).copied().is_some_and(is_ident_start) {
            return false;
        }
        scan += 1;
        while self.bytes.get(scan).copied().is_some_and(is_ident_continue) {
            scan += 1;
        }
        // Skip code whitespace and comments at `scan` without mutating `self`.
        loop {
            while let Some(&b) = self.bytes.get(scan) {
                if matches!(b, b' ' | b'\t' | b'\n' | b'\r') {
                    scan += 1;
                } else {
                    break;
                }
            }
            if self.bytes.get(scan) == Some(&b'/') && self.bytes.get(scan + 1) == Some(&b'/') {
                scan += 2;
                while let Some(&b) = self.bytes.get(scan) {
                    if b == b'\n' {
                        break;
                    }
                    scan += 1;
                }
                continue;
            }
            if self.bytes.get(scan) == Some(&b'/') && self.bytes.get(scan + 1) == Some(&b'*') {
                scan += 2;
                let mut cdepth = 1usize;
                while cdepth > 0 && scan < self.bytes.len() {
                    if self.bytes.get(scan) == Some(&b'/')
                        && self.bytes.get(scan + 1) == Some(&b'*')
                    {
                        scan += 2;
                        cdepth += 1;
                    } else if self.bytes.get(scan) == Some(&b'*')
                        && self.bytes.get(scan + 1) == Some(&b'/')
                    {
                        scan += 2;
                        cdepth -= 1;
                    } else {
                        scan += 1;
                    }
                }
                if cdepth > 0 {
                    return false;
                }
                continue;
            }
            break;
        }
        self.bytes.get(scan) == Some(&b':')
    }

    fn advance_char(&mut self) -> Option<char> {
        let ch = self.src[self.pos..].chars().next()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }

    /// Skip whitespace and `//` / `/* ... */` comments in code mode only.
    fn skip_code_ws(&mut self) {
        loop {
            while let Some(b) = self.peek() {
                if matches!(b, b' ' | b'\t' | b'\n' | b'\r') {
                    self.pos += 1;
                } else {
                    break;
                }
            }
            if self.peek() == Some(b'/') && self.peek_at(1) == Some(b'/') {
                self.pos += 2;
                while let Some(b) = self.peek() {
                    if b == b'\n' {
                        break;
                    }
                    self.advance_char();
                }
                continue;
            }
            if self.peek() == Some(b'/') && self.peek_at(1) == Some(b'*') {
                let start = self.pos;
                self.pos += 2;
                let mut depth = 1usize;
                while depth > 0 && self.pos < self.bytes.len() {
                    if self.peek() == Some(b'/') && self.peek_at(1) == Some(b'*') {
                        self.pos += 2;
                        depth += 1;
                    } else if self.peek() == Some(b'*') && self.peek_at(1) == Some(b'/') {
                        self.pos += 2;
                        depth -= 1;
                    } else {
                        self.advance_char();
                    }
                }
                if depth > 0 {
                    self.error("unclosed block comment", start..self.pos);
                    break;
                }
                continue;
            }
            break;
        }
    }

    fn parse_markup(&mut self, stop_at_rbracket: bool, depth: usize) -> (Markup, usize) {
        let start = self.pos;
        let mut items = Vec::new();
        if depth >= MAX_DEPTH {
            self.error("rich text nesting limit exceeded", start..start);
            return (Markup { items }, 1);
        }

        let mut text_start: Option<usize> = None;
        let mut bracket_depth: usize = 0;
        let mut max_item_height = 0usize;

        let flush_text = |items: &mut Vec<MarkupItem>, text_start: &mut Option<usize>, end: usize| {
            if let Some(s) = text_start.take()
                && s < end
            {
                items.push(MarkupItem::Text(s..end));
            }
        };

        while let Some(b) = self.peek() {
            match b {
                b']' if stop_at_rbracket && bracket_depth == 0 => {
                    flush_text(&mut items, &mut text_start, self.pos);
                    break;
                }
                b'[' if stop_at_rbracket => {
                    text_start.get_or_insert(self.pos);
                    bracket_depth += 1;
                    self.pos += 1;
                }
                b']' if stop_at_rbracket => {
                    text_start.get_or_insert(self.pos);
                    bracket_depth -= 1;
                    self.pos += 1;
                }
                b'\\' => {
                    if let Some(esc) = self.try_parse_markup_escape() {
                        flush_text(&mut items, &mut text_start, esc.start_pos());
                        items.push(esc);
                    } else {
                        text_start.get_or_insert(self.pos);
                        self.pos += 1;
                    }
                }
                b'#' => {
                    flush_text(&mut items, &mut text_start, self.pos);
                    let (item, item_height) = self.parse_hash_expr(depth + 1);
                    max_item_height = max_item_height.max(item_height);
                    items.push(item);
                }
                _ => {
                    text_start.get_or_insert(self.pos);
                    self.advance_char();
                }
            }
        }

        flush_text(&mut items, &mut text_start, self.pos);
        (Markup { items }, max_item_height.saturating_add(1))
    }

    /// Attempt to parse a backslash escape in markup mode.
    ///
    /// Supports `\u{HEX}` and `\` followed by any ASCII punctuation (`\#`, `\\`, `\[`, `\]`,
    /// `\*`, `\_`, etc.). Returns `None` when `\` is followed by whitespace, EOF, or a regular
    /// character (leaving `\` as literal markup text).
    fn try_parse_markup_escape(&mut self) -> Option<MarkupItem> {
        let start = self.pos;
        debug_assert_eq!(self.peek(), Some(b'\\'));
        let next = self.peek_at(1)?;
        if next == b'u' && self.peek_at(2) == Some(b'{') {
            self.pos += 3;
            let hex_start = self.pos;
            while let Some(b) = self.peek() {
                if b == b'}' || b == b'\n' || b == b'\r' {
                    break;
                }
                self.advance_char();
            }
            let hex_end = self.pos;
            let closed = if self.peek() == Some(b'}') {
                self.pos += 1;
                true
            } else {
                false
            };
            let range = start..self.pos;
            let hex = &self.src[hex_start..hex_end];
            if closed
                && !hex.is_empty()
                && hex.len() <= 6
                && hex.bytes().all(|c| c.is_ascii_hexdigit())
                && let Ok(code) = u32::from_str_radix(hex, 16)
                && let Some(ch) = char::from_u32(code)
            {
                return Some(MarkupItem::Escape { ch, range });
            }
            self.error("invalid unicode escape sequence", range.clone());
            return Some(MarkupItem::Text(range));
        }
        if next.is_ascii_punctuation() {
            self.pos += 2;
            return Some(MarkupItem::Escape {
                ch: next as char,
                range: start..self.pos,
            });
        }
        None
    }

    fn parse_hash_expr(&mut self, depth: usize) -> (MarkupItem, usize) {
        let hash_start = self.pos;
        debug_assert_eq!(self.peek(), Some(b'#'));
        self.pos += 1;
        let hash_range = hash_start..self.pos;

        if depth >= MAX_DEPTH {
            self.error("rich text nesting limit exceeded", hash_range.clone());
            return (
                MarkupItem::HashExpr {
                    hash_range,
                    expr: Expr::Error {
                        range: self.pos..self.pos,
                    },
                    semi_range: None,
                },
                1,
            );
        }

        let (expr, expr_height) = if self.at_keyword("let") {
            self.parse_let_binding(depth + 1)
        } else {
            self.parse_hash_code_expr(hash_range.clone(), depth + 1)
        };

        let semi_range = if !matches!(expr, Expr::Error { .. }) && self.peek() == Some(b';') {
            let s = self.pos;
            self.pos += 1;
            Some(s..self.pos)
        } else {
            None
        };

        (
            MarkupItem::HashExpr {
                hash_range,
                expr,
                semi_range,
            },
            expr_height,
        )
    }

    fn at_keyword(&self, kw: &str) -> bool {
        self.src[self.pos..].starts_with(kw)
            && !self
                .peek_at(kw.len())
                .is_some_and(is_ident_continue)
    }

    fn parse_let_binding(&mut self, depth: usize) -> (Expr, usize) {
        let let_start = self.pos;
        self.pos += "let".len();
        let let_range = let_start..self.pos;

        self.skip_code_ws();
        if self.peek() == Some(b'(') {
            let err_start = self.pos;
            self.pos += 1;
            self.error(
                "only simple text constants are allowed; functions and destructuring are disabled",
                let_start..self.pos,
            );
            return (
                Expr::LetBinding {
                    let_range,
                    name: None,
                    init: None,
                    range: let_start..err_start.max(self.pos),
                },
                1,
            );
        }

        let Some(name) = self.try_parse_ident() else {
            self.error("expected constant name after `let`", let_range.clone());
            return (
                Expr::LetBinding {
                    let_range,
                    name: None,
                    init: None,
                    range: let_start..self.pos,
                },
                1,
            );
        };
        if is_reserved_keyword(&name.name) {
            self.error(
                format!("cannot bind reserved keyword `{}`", name.name),
                name.range.clone(),
            );
            return (
                Expr::LetBinding {
                    let_range,
                    name: Some(name),
                    init: None,
                    range: let_start..self.pos,
                },
                1,
            );
        }

        self.skip_code_ws();
        if self.peek() == Some(b'(') {
            self.error(
                "only simple text constants are allowed; functions and destructuring are disabled",
                let_start..self.pos + 1,
            );
            return (
                Expr::LetBinding {
                    let_range,
                    name: Some(name),
                    init: None,
                    range: let_start..self.pos,
                },
                1,
            );
        }

        if self.peek() != Some(b'=') {
            self.error("text constants require an initializer", let_start..self.pos);
            return (
                Expr::LetBinding {
                    let_range,
                    name: Some(name),
                    init: None,
                    range: let_start..self.pos,
                },
                1,
            );
        }
        self.pos += 1; // eat '='
        self.skip_code_ws();

        let (init, init_height) = self.parse_code_expr(depth + 1);
        let end = init.range().end;
        (
            Expr::LetBinding {
                let_range,
                name: Some(name),
                init: Some(Box::new(init)),
                range: let_start..end,
            },
            init_height.saturating_add(1),
        )
    }

    /// Parse the code expression immediately following `#` (no leading whitespace skipped).
    fn parse_hash_code_expr(&mut self, hash_range: Range<usize>, depth: usize) -> (Expr, usize) {
        match self.peek() {
            Some(b'{') => {
                let brace_start = self.pos;
                self.pos += 1;
                self.error(
                    "code blocks `{...}` are not allowed in rich text",
                    brace_start..self.pos,
                );
                (
                    Expr::Error {
                        range: brace_start..self.pos,
                    },
                    1,
                )
            }
            Some(b)
                if is_ident_start(b)
                    || b.is_ascii_digit()
                    || matches!(b, b'(' | b'[' | b'"' | b'+' | b'-') =>
            {
                self.parse_code_expr(depth)
            }
            _ => {
                self.error(
                    "expected expression after `#` (escape literal `#` as `\\#`)",
                    hash_range,
                );
                (
                    Expr::Error {
                        range: self.pos..self.pos,
                    },
                    1,
                )
            }
        }
    }

    /// Parse one code expression (identifiers, literals, unary `+/-`, parens, content blocks,
    /// field access chains, and function calls).
    ///
    /// Returns `(expr, ast_height)` where `ast_height` is the actual height of `expr` so
    /// mixed parenthesized/postfix chains cannot bypass `MAX_DEPTH` (R2-P1-01).
    fn parse_code_expr(&mut self, depth: usize) -> (Expr, usize) {
        let expr_start = self.pos;
        if depth >= MAX_DEPTH {
            self.error("rich text nesting limit exceeded", expr_start..expr_start);
            return (
                Expr::Error {
                    range: expr_start..expr_start,
                },
                1,
            );
        }
        if !self.bump_node(expr_start..expr_start) {
            return (
                Expr::Error {
                    range: expr_start..expr_start,
                },
                1,
            );
        }

        let (mut expr, mut expr_height) = self.parse_primary(depth + 1);
        if matches!(expr, Expr::Error { .. }) {
            return (expr, 1);
        }

        // Postfix loop: `.field` and immediately-adjacent `(...)` / `[...]`.
        // Track actual constructed AST height (`depth + expr_height`) across primary
        // expressions and postfix wrappers so arbitrarily long or parenthesized postfix
        // chains (e.g. `#((x).a.a...).a.a...`) cannot exceed `MAX_DEPTH` (P0-01, R2-P1-01).
        loop {
            // `.ident` field access (only when `.` is immediately followed by an ident start,
            // so trailing sentence punctuation like `#env.name.` stays literal markup text).
            if self.peek() == Some(b'.') && self.peek_at(1).is_some_and(is_ident_start) {
                let next_height = expr_height.saturating_add(1);
                let total_depth = depth.saturating_add(next_height);
                if total_depth > MAX_DEPTH || !self.bump_node(self.pos..self.pos + 1) {
                    if total_depth > MAX_DEPTH {
                        self.error(
                            "rich text nesting limit exceeded",
                            expr_start..self.pos + 1,
                        );
                    }
                    // Skip remaining `.ident` segments linearly without allocating AST nodes.
                    while self.peek() == Some(b'.') && self.peek_at(1).is_some_and(is_ident_start) {
                        self.pos += 2;
                        while self.peek().is_some_and(is_ident_continue) {
                            self.pos += 1;
                        }
                    }
                    return (
                        Expr::Error {
                            range: expr_start..self.pos,
                        },
                        1,
                    );
                }
                self.pos += 1;
                let field = self.try_parse_ident().expect("checked is_ident_start");
                let range = expr.range().start..field.range.end;
                expr = Expr::FieldAccess {
                    target: Box::new(expr),
                    field,
                    range,
                };
                expr_height = next_height;
                continue;
            }

            // Function call: immediately-adjacent `(...)` and/or `[...]`.
            // Only callable targets (Ident / FieldAccess) take call arguments, so literals
            // like `#1[a]` don't greedily eat brackets.
            if matches!(expr, Expr::Ident(_) | Expr::FieldAccess { .. })
                && matches!(self.peek(), Some(b'(' | b'['))
            {
                let next_height = expr_height.saturating_add(1);
                let total_depth = depth.saturating_add(next_height);
                if total_depth > MAX_DEPTH || !self.bump_node(self.pos..self.pos + 1) {
                    if total_depth > MAX_DEPTH {
                        self.error(
                            "rich text nesting limit exceeded",
                            expr_start..self.pos + 1,
                        );
                    }
                    if self.peek() == Some(b'(') {
                        self.pos += 1;
                        self.skip_to_matching_rparen();
                    }
                    return (
                        Expr::Error {
                            range: expr_start..self.pos,
                        },
                        1,
                    );
                }
                let start = expr.range().start;
                let before = self.pos;
                let (args, args_height) = self.parse_call_args(depth + 1);
                if self.pos == before {
                    break;
                }
                let end = self.pos;
                expr = Expr::FuncCall {
                    callee: Box::new(expr),
                    args,
                    range: start..end,
                };
                expr_height = expr_height.max(args_height).saturating_add(1);
                continue;
            }

            break;
        }

        (expr, expr_height)
    }

    fn parse_primary(&mut self, depth: usize) -> (Expr, usize) {
        let Some(b) = self.peek() else {
            let pos = self.pos;
            self.error("unexpected end of input in rich text expression", pos..pos);
            return (Expr::Error { range: pos..pos }, 1);
        };

        match b {
            b'(' => self.parse_parenthesized(depth + 1),
            b'[' => self.parse_content_block(depth + 1),
            b'"' => (self.parse_string(), 1),
            b'+' | b'-' => {
                let start = self.pos;
                let op = if b == b'-' { UnaryOp::Neg } else { UnaryOp::Pos };
                self.pos += 1;
                let (operand, op_height) = self.parse_code_expr(depth + 1);
                let end = operand.range().end;
                (
                    Expr::Unary {
                        op,
                        expr: Box::new(operand),
                        range: start..end,
                    },
                    op_height.saturating_add(1),
                )
            }
            b if b.is_ascii_digit() => (self.parse_number(), 1),
            b if is_ident_start(b) => {
                let ident = self.try_parse_ident().expect("checked is_ident_start");
                let expr = match ident.name.as_str() {
                    "true" => Expr::Bool {
                        value: true,
                        range: ident.range,
                    },
                    "false" => Expr::Bool {
                        value: false,
                        range: ident.range,
                    },
                    "none" => Expr::None { range: ident.range },
                    "auto" => Expr::Auto { range: ident.range },
                    _ => Expr::Ident(ident),
                };
                (expr, 1)
            }
            _ => {
                let start = self.pos;
                self.advance_char();
                self.error(
                    format!("unexpected `{}` in rich text expression", &self.src[start..self.pos]),
                    start..self.pos,
                );
                (
                    Expr::Error {
                        range: start..self.pos,
                    },
                    1,
                )
            }
        }
    }

    fn try_parse_ident(&mut self) -> Option<Ident> {
        let start = self.pos;
        if !self.peek().is_some_and(is_ident_start) {
            return None;
        }
        self.pos += 1;
        while self.peek().is_some_and(is_ident_continue) {
            self.pos += 1;
        }
        Some(Ident {
            name: self.src[start..self.pos].to_owned(),
            range: start..self.pos,
        })
    }

    fn parse_parenthesized(&mut self, depth: usize) -> (Expr, usize) {
        let open_start = self.pos;
        debug_assert_eq!(self.peek(), Some(b'('));
        self.pos += 1;
        let open_range = open_start..self.pos;

        self.skip_code_ws();
        if self.peek() == Some(b')') {
            let close_start = self.pos;
            self.pos += 1;
            let range = open_start..self.pos;
            self.error("empty parenthesized expression", range.clone());
            return (
                Expr::Parenthesized {
                    open_range,
                    expr: Box::new(Expr::Error {
                        range: close_start..close_start,
                    }),
                    close_range: Some(close_start..self.pos),
                    range,
                },
                2,
            );
        }

        let (inner, inner_height) = self.parse_code_expr(depth + 1);
        self.skip_code_ws();

        let close_range = if self.peek() == Some(b')') {
            let c_start = self.pos;
            self.pos += 1;
            Some(c_start..self.pos)
        } else {
            let err_start = self.pos;
            // Consume unexpected tokens up to matching `)` for clean recovery.
            let mut paren_depth = 0usize;
            while let Some(b) = self.peek() {
                if b == b'(' {
                    paren_depth += 1;
                    self.pos += 1;
                } else if b == b')' {
                    if paren_depth == 0 {
                        break;
                    }
                    paren_depth -= 1;
                    self.pos += 1;
                } else {
                    self.advance_char();
                }
            }
            if err_start < self.pos {
                self.error(
                    "operators and extra tokens are not allowed inside `(...)`",
                    err_start..self.pos,
                );
            }
            if self.peek() == Some(b')') {
                let c_start = self.pos;
                self.pos += 1;
                Some(c_start..self.pos)
            } else {
                self.error("unclosed parenthesis", open_range.clone());
                None
            }
        };

        let end = close_range.as_ref().map_or(self.pos, |r| r.end);
        (
            Expr::Parenthesized {
                open_range,
                expr: Box::new(inner),
                close_range,
                range: open_start..end,
            },
            inner_height.saturating_add(1),
        )
    }

    fn parse_content_block(&mut self, depth: usize) -> (Expr, usize) {
        let open_start = self.pos;
        debug_assert_eq!(self.peek(), Some(b'['));
        self.pos += 1;
        let open_range = open_start..self.pos;

        let (body, body_height) = self.parse_markup(true, depth + 1);
        let close_range = if self.peek() == Some(b']') {
            let c_start = self.pos;
            self.pos += 1;
            Some(c_start..self.pos)
        } else {
            self.error("unclosed content block `[...]`", open_range.clone());
            None
        };

        let end = close_range.as_ref().map_or(self.pos, |r| r.end);
        (
            Expr::ContentBlock {
                open_range,
                body,
                close_range,
                range: open_start..end,
            },
            body_height.saturating_add(1),
        )
    }

    fn parse_call_args(&mut self, depth: usize) -> (CallArgs, usize) {
        let mut delim_ranges = Vec::new();
        let mut items = Vec::new();
        let mut max_arg_height = 0usize;

        if depth >= MAX_DEPTH {
            let pos = self.pos;
            self.error("rich text nesting limit exceeded", pos..pos);
            return (
                CallArgs {
                    delim_ranges,
                    items,
                },
                0,
            );
        }

        if self.peek() == Some(b'(') {
            let open_start = self.pos;
            self.pos += 1;
            delim_ranges.push(open_start..self.pos);

            // Check depth/node budget BEFORE attempting argument lookahead so deeply nested
            // calls cannot trigger O(n^2) rescanning (P0-03).
            if depth + 2 > MAX_DEPTH || self.nodes > MAX_NODES {
                self.error("rich text nesting limit exceeded", open_start..self.pos);
                self.skip_to_matching_rparen();
                return (
                    CallArgs {
                        delim_ranges,
                        items,
                    },
                    0,
                );
            }

            loop {
                self.skip_code_ws();
                let iter_start = self.pos;
                match self.peek() {
                    None => {
                        self.error("unclosed argument list `(...)`", open_start..self.pos);
                        break;
                    }
                    Some(b')') => {
                        let c_start = self.pos;
                        self.pos += 1;
                        delim_ranges.push(c_start..self.pos);
                        break;
                    }
                    Some(b'.') if self.peek_at(1) == Some(b'.') => {
                        let spread_start = self.pos;
                        self.pos += 2;
                        self.skip_code_ws();
                        if !matches!(self.peek(), None | Some(b',' | b')')) {
                            let _ = self.parse_code_expr(depth + 1);
                        }
                        self.error("spread text arguments are disabled", spread_start..self.pos);
                    }
                    _ => {
                        if self.nodes > MAX_NODES {
                            self.skip_to_matching_rparen();
                            break;
                        }
                        let (arg, arg_height) = self.parse_single_arg(depth + 1);
                        max_arg_height = max_arg_height.max(arg_height);
                        items.push(arg);
                    }
                }

                self.skip_code_ws();
                match self.peek() {
                    Some(b',') => {
                        let comma_start = self.pos;
                        self.pos += 1;
                        delim_ranges.push(comma_start..self.pos);
                    }
                    Some(b')') => {
                        let c_start = self.pos;
                        self.pos += 1;
                        delim_ranges.push(c_start..self.pos);
                        break;
                    }
                    None => {
                        self.error("unclosed argument list `(...)`", open_start..self.pos);
                        break;
                    }
                    _ => {
                        let pos = self.pos;
                        self.error("expected `,` or `)` in argument list", pos..pos);
                        // Guarantee O(n) forward progress without quadratic rescanning.
                        if self.pos == iter_start {
                            if self.nodes > MAX_NODES || self.errors.len() >= MAX_ERRORS {
                                self.skip_to_matching_rparen();
                                break;
                            }
                            let before_skip = self.pos;
                            self.skip_one_token_or_char();
                            if self.pos == before_skip {
                                break;
                            }
                            continue;
                        }
                        if matches!(
                            self.peek(),
                            Some(b'[' | b'"' | b'(' | b'+' | b'-')
                        ) || self
                            .peek()
                            .is_some_and(|c| is_ident_start(c) || c.is_ascii_digit())
                        {
                            // Next iteration will parse it as an argument.
                            continue;
                        }
                        self.skip_one_token_or_char();
                    }
                }
            }
        }

        // Immediately-adjacent trailing content block arguments: `#ruby("a")[b]`, `#strong[a]`, `#id[a][b]`.
        while self.peek() == Some(b'[') {
            if depth + 1 >= MAX_DEPTH || self.nodes > MAX_NODES {
                self.error("rich text nesting limit exceeded", self.pos..self.pos + 1);
                break;
            }
            let (block, block_height) = self.parse_content_block(depth + 1);
            max_arg_height = max_arg_height.max(block_height);
            items.push(Arg {
                name: None,
                colon_range: None,
                value: block,
            });
        }

        (
            CallArgs {
                delim_ranges,
                items,
            },
            max_arg_height,
        )
    }

    fn parse_single_arg(&mut self, depth: usize) -> (Arg, usize) {
        if depth + 1 >= MAX_DEPTH || self.nodes > MAX_NODES {
            let pos = self.pos;
            if depth + 1 >= MAX_DEPTH {
                self.error("rich text nesting limit exceeded", pos..pos);
            }
            return (
                Arg {
                    name: None,
                    colon_range: None,
                    value: Expr::Error { range: pos..pos },
                },
                1,
            );
        }

        // Check for named argument `ident : expr` using zero-allocation lookahead.
        if self.is_named_arg_ahead() {
            let ident = self.try_parse_ident().expect("checked is_named_arg_ahead");
            self.skip_code_ws();
            debug_assert_eq!(self.peek(), Some(b':'));
            let colon_start = self.pos;
            self.pos += 1;
            let colon_range = colon_start..self.pos;
            self.skip_code_ws();
            let (value, height) = self.parse_code_expr(depth + 1);
            return (
                Arg {
                    name: Some(ident),
                    colon_range: Some(colon_range),
                    value,
                },
                height,
            );
        }

        let (value, height) = self.parse_code_expr(depth + 1);
        (
            Arg {
                name: None,
                colon_range: None,
                value,
            },
            height,
        )
    }

    fn parse_string(&mut self) -> Expr {
        let start = self.pos;
        debug_assert_eq!(self.peek(), Some(b'"'));
        self.pos += 1;

        let mut value = String::new();
        let mut closed = false;
        while let Some(b) = self.peek() {
            match b {
                b'"' => {
                    self.pos += 1;
                    closed = true;
                    break;
                }
                b'\\' => {
                    let esc_start = self.pos;
                    self.pos += 1;
                    let Some(esc) = self.peek() else {
                        break;
                    };
                    match esc {
                        b'"' => {
                            self.pos += 1;
                            value.push('"');
                        }
                        b'\\' => {
                            self.pos += 1;
                            value.push('\\');
                        }
                        b'n' => {
                            self.pos += 1;
                            value.push('\n');
                        }
                        b'r' => {
                            self.pos += 1;
                            value.push('\r');
                        }
                        b't' => {
                            self.pos += 1;
                            value.push('\t');
                        }
                        b'u' if self.peek_at(1) == Some(b'{') => {
                            self.pos += 2;
                            let hex_start = self.pos;
                            while let Some(hb) = self.peek() {
                                if hb == b'}' || hb == b'"' || hb == b'\n' {
                                    break;
                                }
                                self.advance_char();
                            }
                            let hex_end = self.pos;
                            let has_close = if self.peek() == Some(b'}') {
                                self.pos += 1;
                                true
                            } else {
                                false
                            };
                            let hex = &self.src[hex_start..hex_end];
                            if has_close
                                && !hex.is_empty()
                                && hex.len() <= 6
                                && hex.bytes().all(|c| c.is_ascii_hexdigit())
                                && let Ok(code) = u32::from_str_radix(hex, 16)
                                && let Some(ch) = char::from_u32(code)
                            {
                                value.push(ch);
                            } else {
                                self.error(
                                    "invalid unicode escape sequence in string literal",
                                    esc_start..self.pos,
                                );
                            }
                        }
                        _ => {
                            self.advance_char();
                            self.error(
                                "invalid escape sequence in string literal",
                                esc_start..self.pos,
                            );
                        }
                    }
                }
                _ => {
                    if let Some(ch) = self.advance_char() {
                        value.push(ch);
                    }
                }
            }
        }

        if !closed {
            self.error("unclosed string literal", start..self.pos);
        }

        Expr::Str {
            value,
            range: start..self.pos,
        }
    }

    fn parse_number(&mut self) -> Expr {
        let start = self.pos;
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.pos += 1;
        }

        let mut is_float = false;
        if self.peek() == Some(b'.') && self.peek_at(1).is_some_and(|b| b.is_ascii_digit()) {
            is_float = true;
            self.pos += 1;
            while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                self.pos += 1;
            }
        }

        if matches!(self.peek(), Some(b'e' | b'E')) {
            let exp_offset = if matches!(self.peek_at(1), Some(b'+' | b'-')) {
                2
            } else {
                1
            };
            if self.peek_at(exp_offset).is_some_and(|b| b.is_ascii_digit()) {
                is_float = true;
                self.pos += exp_offset;
                while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                    self.pos += 1;
                }
            }
        }

        let num_end = self.pos;
        let num_str = &self.src[start..num_end];

        // Check for an immediately-attached unit suffix (`%`, `em`, `deg`, `rad`, `pt`, `mm`, `cm`, `in`, `fr`).
        let unit = if self.peek() == Some(b'%') {
            self.pos += 1;
            Some(Unit::Percent)
        } else if self.peek().is_some_and(is_ident_start) {
            let u_start = self.pos;
            while self.peek().is_some_and(is_ident_continue) {
                self.pos += 1;
            }
            let suffix = &self.src[u_start..self.pos];
            match suffix {
                "em" => Some(Unit::Em),
                "deg" => Some(Unit::Deg),
                "rad" => Some(Unit::Rad),
                "pt" => Some(Unit::Pt),
                "mm" => Some(Unit::Mm),
                "cm" => Some(Unit::Cm),
                "in" => Some(Unit::In),
                "fr" => Some(Unit::Fr),
                _ => {
                    self.error(format!("unknown numeric unit `{suffix}`"), start..self.pos);
                    return Expr::Error {
                        range: start..self.pos,
                    };
                }
            }
        } else {
            None
        };

        let range = start..self.pos;
        if let Some(unit) = unit {
            match num_str.parse::<f64>() {
                Ok(value) => Expr::Numeric { value, unit, range },
                Err(_) => {
                    self.error("invalid numeric literal", range.clone());
                    Expr::Error { range }
                }
            }
        } else if is_float {
            match num_str.parse::<f64>() {
                Ok(value) => Expr::Float { value, range },
                Err(_) => {
                    self.error("invalid floating-point literal", range.clone());
                    Expr::Error { range }
                }
            }
        } else {
            match num_str.parse::<i64>() {
                Ok(value) => Expr::Int { value, range },
                Err(_) => {
                    self.error("integer literal overflow", range.clone());
                    Expr::Error { range }
                }
            }
        }
    }
}

impl MarkupItem {
    fn start_pos(&self) -> usize {
        self.range().start
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn markup_height(markup: &Markup) -> usize {
        let max_child = markup
            .items
            .iter()
            .filter_map(|item| match item {
                MarkupItem::HashExpr { expr, .. } => Some(expr_height(expr)),
                MarkupItem::Text(_) | MarkupItem::Escape { .. } => None,
            })
            .max()
            .unwrap_or(0);
        max_child + 1
    }

    fn expr_height(expr: &Expr) -> usize {
        match expr {
            Expr::Ident(_)
            | Expr::Bool { .. }
            | Expr::None { .. }
            | Expr::Auto { .. }
            | Expr::Int { .. }
            | Expr::Float { .. }
            | Expr::Numeric { .. }
            | Expr::Str { .. }
            | Expr::Error { .. } => 1,
            Expr::Unary { expr: inner, .. }
            | Expr::Parenthesized { expr: inner, .. }
            | Expr::FieldAccess { target: inner, .. } => expr_height(inner) + 1,
            Expr::ContentBlock { body, .. } => markup_height(body) + 1,
            Expr::LetBinding { init, .. } => init.as_deref().map_or(0, expr_height) + 1,
            Expr::FuncCall { callee, args, .. } => {
                let callee_h = expr_height(callee);
                let args_h = args
                    .items
                    .iter()
                    .map(|arg| expr_height(&arg.value))
                    .max()
                    .unwrap_or(0);
                callee_h.max(args_h) + 1
            }
        }
    }

    #[test]
    fn regression_r2_p1_01_mixed_parenthesized_postfix_chains_respect_max_depth() {
        let mut expression = "x".to_owned();
        for _ in 0..10 {
            expression = format!("({expression}){}", ".a".repeat(30));
        }
        let parsed = parse(&format!("#{expression}"));
        assert!(
            !parsed.errors.is_empty(),
            "mixed parenthesized postfix chain must trigger nesting limit error"
        );
        let height = markup_height(&parsed.markup);
        assert!(
            height <= MAX_DEPTH,
            "constructed AST height {height} exceeded MAX_DEPTH ({MAX_DEPTH})"
        );

        // Also test call-arg + postfix and unary + parenthesized postfix mixes.
        let call_mix = format!("#f((x){}){}", ".a".repeat(30), ".b".repeat(40));
        let parsed_call = parse(&call_mix);
        assert!(!parsed_call.errors.is_empty());
        assert!(markup_height(&parsed_call.markup) <= MAX_DEPTH);

        let unary_mix = format!("#(-(x){}){}", ".a".repeat(30), ".b".repeat(40));
        let parsed_unary = parse(&unary_mix);
        assert!(!parsed_unary.errors.is_empty());
        assert!(markup_height(&parsed_unary.markup) <= MAX_DEPTH);
    }
}
