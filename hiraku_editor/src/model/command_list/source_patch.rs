use super::render::render_command_replacement;
use super::types::{CommandFields, CommandItem};
use hiraku_script::ast::{ExprKind, Stmt};
use std::ops::Range;

/// Precomputed byte offsets of every line start for $O(\log L)$ line-number lookups.
pub(super) struct LineIndex {
    starts: Vec<usize>,
}

impl LineIndex {
    pub(super) fn new(source: &str) -> Self {
        let mut starts = vec![0usize];
        for (i, &b) in source.as_bytes().iter().enumerate() {
            if b == b'\n' {
                starts.push(i + 1);
            }
        }
        Self { starts }
    }

    pub(super) fn line_at(&self, byte_offset: usize) -> usize {
        self.starts.partition_point(|&s| s <= byte_offset).max(1)
    }
}

/// Generates updated `.hks` code for a single command and splices it into `source`
/// at `item.span`.
pub fn apply_command_edit(source: &str, item: &CommandItem, fields: &CommandFields) -> Option<String> {
    let replacement = render_command_replacement(source, item, fields)?;
    let mut out = String::with_capacity(source.len() + replacement.len());
    out.push_str(&source[..item.span.start]);
    out.push_str(&replacement);
    out.push_str(&source[item.span.end..]);
    Some(out)
}

pub(super) fn full_lines_range(source: &str, span: &Range<usize>) -> Range<usize> {
    let start = source[..span.start].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let end = source[span.end..]
        .find('\n')
        .map(|i| span.end + i + 1)
        .unwrap_or(source.len());
    start..end
}

pub fn escape_hks_string(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('\t', "\\t")
}

/// Quote literal data such as catalog IDs. HKS interpolates `${...}` even
/// after unescaping a string, so separate the two characters in that case.
pub(crate) fn quote_hks_string(value: &str) -> String {
    let escaped = escape_hks_string(value).replace("${", "$\" + \"{");
    format!("\"{escaped}\"")
}

pub(super) fn slice(source: &str, range: Range<usize>) -> String {
    source
        .get(range)
        .unwrap_or("")
        .trim()
        .to_string()
}

/// Collapses multi-line expressions (such as `par { ... }`) into a compact single-line summary.
pub(super) fn collapse_single_line(text: &str) -> String {
    let mut first = text.lines().next().unwrap_or("").trim().to_string();
    if text.contains('\n') {
        if first.ends_with('{') {
            first.push_str(" ... }");
        } else {
            first.push_str(" ...");
        }
    }
    first
}

pub(super) fn leading_indent_level(line: &str) -> usize {
    let spaces = line
        .bytes()
        .take_while(|&b| b == b' ' || b == b'\t')
        .map(|b| if b == b'\t' { 4 } else { 1 })
        .sum::<usize>();
    spaces / 4
}

pub(super) fn find_matching_brace(s: &str, open_idx: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut depth = 0usize;
    let mut in_str = false;
    let mut escape = false;
    for (idx, &b) in bytes.iter().enumerate().skip(open_idx) {
        if in_str {
            if escape {
                escape = false;
            } else if b == b'\\' {
                escape = true;
            } else if b == b'"' {
                in_str = false;
            }
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'{' => depth += 1,
            b'}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(idx);
                }
            }
            _ => {}
        }
    }
    None
}

pub(super) fn extract_balanced_brace_slice(s: &str) -> Option<&str> {
    let open = find_top_level_open_brace(s)?;
    let close = find_matching_brace(s, open)?;
    Some(&s[open..=close])
}

/// Finds the first `{` at top level (outside string literals, parentheses, and `.{ ... }` struct literals).
pub(super) fn find_top_level_open_brace(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut paren_depth = 0usize;
    let mut struct_depth = 0usize;
    let mut in_str = false;
    let mut escape = false;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            if escape {
                escape = false;
            } else if b == b'\\' {
                escape = true;
            } else if b == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'(' => paren_depth += 1,
            b')' => paren_depth = paren_depth.saturating_sub(1),
            b'.' if bytes.get(i + 1) == Some(&b'{') => {
                struct_depth += 1;
                i += 1;
            }
            b'{' => {
                if paren_depth == 0 && struct_depth == 0 {
                    return Some(i);
                }
                if struct_depth > 0 {
                    struct_depth += 1;
                }
            }
            b'}' => {
                struct_depth = struct_depth.saturating_sub(1);
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Replaces only the first string literal argument of the root call in a fluent chain
/// (e.g. `bg("old").frame(...).transition(.fade)` -> `bg("new").frame(...).transition(.fade)`).
pub(super) fn patch_root_call_first_string_arg(old: &str, new_val: &str) -> Option<String> {
    let parsed = hiraku_script::parse_program(old).ok()?;
    let Stmt::Expr(expr) = parsed.statements.first()? else {
        return None;
    };
    let mut cur = expr;
    let first_arg_span = loop {
        match &cur.kind {
            ExprKind::Call {
                callee, arguments, ..
            } => match &callee.kind {
                ExprKind::Member { object, .. }
                    if matches!(object.kind, ExprKind::Call { .. }) =>
                {
                    cur = object.as_ref();
                }
                _ => {
                    let first = arguments.first()?;
                    break first.value.span.start..first.value.span.end;
                }
            },
            _ => return None,
        }
    };
    if first_arg_span.start > first_arg_span.end || first_arg_span.end > old.len() {
        return None;
    }
    let mut out = String::with_capacity(old.len() + new_val.len() + 4);
    out.push_str(&old[..first_arg_span.start]);
    out.push('"');
    out.push_str(&escape_hks_string(new_val));
    out.push('"');
    out.push_str(&old[first_arg_span.end..]);
    Some(out)
}

pub(super) fn stmt_span(stmt: &Stmt) -> Range<usize> {
    match stmt {
        Stmt::Return { span, .. }
        | Stmt::Property { span, .. }
        | Stmt::Extend { span, .. }
        | Stmt::Protocol { span, .. }
        | Stmt::Enum { span, .. }
        | Stmt::Struct { span, .. }
        | Stmt::TypeAlias { span, .. }
        | Stmt::Function { span, .. }
        | Stmt::Let { span, .. }
        | Stmt::LetDestructure { span, .. }
        | Stmt::Global { span, .. }
        | Stmt::Assign { span, .. }
        | Stmt::If { span, .. }
        | Stmt::While { span, .. }
        | Stmt::Break { span }
        | Stmt::Continue { span } => span.start..span.end,
        Stmt::Expr(e) => e.span.start..e.span.end,
    }
}
