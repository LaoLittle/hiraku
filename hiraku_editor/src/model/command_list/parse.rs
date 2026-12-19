use super::handles::HandleTypeEnv;
use super::parse_statements::collect_stmt;
use super::source_patch::{LineIndex, leading_indent_level, slice};
use super::types::{CommandFields, CommandItem, CommandKind};
use super::values::{callee_name, expr_as_string};
use hiraku_script::ast::{Expr, ExprKind};
use std::collections::BTreeMap;

/// Parses a `.hks` script into a flattened, indented Command List combining
/// AST statements and standalone `//` comments in source order.
pub fn parse_command_list(source: &str) -> (Vec<CommandItem>, Option<String>) {
    let line_idx = LineIndex::new(source);
    let mut items = Vec::new();
    let comments = collect_comment_items(source, &line_idx);

    let parse_error = match hiraku_script::parse_program(source) {
        Ok(program) => {
            let mut handle_env: HandleTypeEnv = BTreeMap::new();
            for stmt in &program.statements {
                collect_stmt(source, &line_idx, stmt, 0, &mut handle_env, &mut items);
            }
            None
        }
        Err(errors) => {
            let msg = errors
                .into_iter()
                .map(|e| format!("{}..{}: {}", e.span.start, e.span.end, e.message))
                .collect::<Vec<_>>()
                .join("\n");
            // Fall back to line-based raw items so the user can still inspect & fix broken scripts.
            let mut offset = 0;
            for line_text in source.split_inclusive('\n') {
                let trimmed = line_text.trim();
                let start = offset + line_text.find(trimmed).unwrap_or(0);
                let end = start + trimmed.len();
                if !trimmed.is_empty() && !trimmed.starts_with("//") {
                    items.push(CommandItem {
                        id: 0,
                        indent: leading_indent_level(line_text),
                        kind: CommandKind::Raw,
                        span: start..end,
                        line: line_idx.line_at(start),
                        summary: trimmed.to_string(),
                        raw_source: trimmed.to_string(),
                        fields: CommandFields::Raw {
                            code: trimmed.to_string(),
                        },
                    });
                }
                offset += line_text.len();
            }
            Some(msg)
        }
    };

    items.extend(comments);
    items.sort_by_key(|item| (item.span.start, item.indent));
    for (idx, item) in items.iter_mut().enumerate() {
        item.id = idx;
    }

    (items, parse_error)
}

fn collect_comment_items(source: &str, line_idx: &LineIndex) -> Vec<CommandItem> {
    let mut out = Vec::new();
    let mut offset = 0;
    for raw_line in source.split_inclusive('\n') {
        let trimmed = raw_line.trim();
        if let Some(body) = trimmed.strip_prefix("//") {
            let rel = raw_line.find("//").unwrap_or(0);
            let start = offset + rel;
            let end = start + trimmed.len();
            let text = body.trim().to_string();
            out.push(CommandItem {
                id: 0,
                indent: leading_indent_level(raw_line),
                kind: CommandKind::Comment,
                span: start..end,
                line: line_idx.line_at(start),
                summary: text.clone(),
                raw_source: trimmed.to_string(),
                fields: CommandFields::Comment { text },
            });
        }
        offset += raw_line.len();
    }
    out
}

pub(super) fn extract_option_chain<'a>(
    expr: &'a Expr,
) -> Option<(
    &'a [hiraku_script::ast::Argument],
    Option<&'a hiraku_script::ast::Block>,
    Vec<(String, &'a [hiraku_script::ast::Argument])>,
)> {
    let mut modifiers = Vec::new();
    let mut outer_block = None;
    let mut cur = expr;
    while let ExprKind::Call {
        callee,
        arguments,
        trailing_block,
        ..
    } = &cur.kind
    {
        if outer_block.is_none() {
            outer_block = trailing_block.as_ref();
        }
        match &callee.kind {
            ExprKind::Ident(name) if name == "option" => {
                modifiers.reverse();
                return Some((arguments.as_slice(), outer_block, modifiers));
            }
            ExprKind::Member { object, name } if matches!(object.kind, ExprKind::Call { .. }) => {
                modifiers.push((name.clone(), arguments.as_slice()));
                cur = object;
            }
            _ => return None,
        }
    }
    None
}

pub(super) fn has_zero_arg_chain(
    chain: &[(String, &[hiraku_script::ast::Argument])],
    method: &str,
) -> bool {
    chain
        .iter()
        .skip(1)
        .any(|(m, args)| m == method && args.is_empty())
}

pub(super) fn flatten_call_chain<'a>(expr: &'a Expr) -> Vec<(String, &'a [hiraku_script::ast::Argument])> {
    let mut chain = Vec::new();
    let mut cur = expr;
    while let ExprKind::Call {
        callee, arguments, ..
    } = &cur.kind
    {
        match &callee.kind {
            ExprKind::Member { object, name } => {
                // If `object` is another Call, it's a fluent method chain; otherwise it's `ns.fn(...)`.
                if matches!(object.kind, ExprKind::Call { .. }) {
                    chain.push((name.clone(), arguments.as_slice()));
                    cur = object;
                } else {
                    chain.push((callee_name(callee), arguments.as_slice()));
                    break;
                }
            }
            _ => {
                chain.push((callee_name(callee), arguments.as_slice()));
                break;
            }
        }
    }
    chain.reverse();
    chain
}

pub(super) fn find_chain_arg_text(
    source: &str,
    chain: &[(String, &[hiraku_script::ast::Argument])],
    method: &str,
) -> String {
    chain
        .iter()
        .find(|(m, _)| m == method)
        .and_then(|(_, args)| args.first())
        .map(|a| slice(source, a.value.span.start..a.value.span.end))
        .unwrap_or_default()
}

pub(super) fn find_chain_all_args_text(
    source: &str,
    chain: &[(String, &[hiraku_script::ast::Argument])],
    method: &str,
) -> String {
    chain
        .iter()
        .find(|(m, _)| m == method)
        .map(|(_, args)| {
            args.iter()
                .map(|a| slice(source, a.value.span.start..a.value.span.end))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default()
}

pub(super) fn format_extra_chain(
    source: &str,
    chain: &[(String, &[hiraku_script::ast::Argument])],
    is_handled: impl Fn(&str, usize) -> bool,
) -> String {
    let mut out = String::new();
    for (method, args) in chain.iter().skip(1) {
        if is_handled(method.as_str(), args.len()) {
            continue;
        }
        let arg_str = args
            .iter()
            .map(|a| slice(source, a.value.span.start..a.value.span.end))
            .collect::<Vec<_>>()
            .join(", ");
        out.push_str(&format!(".{method}({arg_str})"));
    }
    out
}

pub(super) fn find_chain_arg_string(
    chain: &[(String, &[hiraku_script::ast::Argument])],
    method: &str,
) -> String {
    chain
        .iter()
        .find(|(m, _)| m == method)
        .and_then(|(_, args)| args.first())
        .and_then(|a| expr_as_string(&a.value))
        .unwrap_or_default()
}
