use super::parse::parse_command_list;
use super::presets::NewCommandPreset;
use super::source_patch::{find_matching_brace, find_top_level_open_brace, full_lines_range};
use super::types::{CommandFields, CommandItem, CommandKind};
use std::ops::Range;

/// Inserts a new command snippet right after `after_item` (or at the end of the file).
pub fn insert_command_after(
    source: &str,
    after_item: Option<&CommandItem>,
    preset: NewCommandPreset,
) -> String {
    let snippet = preset.snippet();
    let Some(item) = after_item else {
        let mut out = source.to_string();
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(snippet);
        out.push('\n');
        return out;
    };

    let line_end = source[item.span.end..]
        .find('\n')
        .map(|i| item.span.end + i + 1)
        .unwrap_or(source.len());
    let indent_str = "    ".repeat(item.indent);
    let indented = snippet
        .lines()
        .map(|l| format!("{indent_str}{l}"))
        .collect::<Vec<_>>()
        .join("\n");

    let mut out = String::with_capacity(source.len() + indented.len() + 2);
    out.push_str(&source[..line_end]);
    if line_end == source.len() && !source.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(&indented);
    out.push('\n');
    out.push_str(&source[line_end..]);
    out
}

/// Inserts a new `option("New Option") { ... }` inside a selected `choice` block,
/// or directly after a selected `option` sibling inside its parent `choice` block.
pub fn insert_option_into_choice(
    source: &str,
    items: &[CommandItem],
    selected_idx: usize,
) -> Option<String> {
    let item = items.get(selected_idx)?;
    match item.kind {
        CommandKind::Choice => {
            let body_snippet = "option(\"New Option\") {\n    \"Narrator\": \"Branch dialogue.\"\n}";
            insert_snippet_into_block(source, item, body_snippet)
        }
        CommandKind::ChoiceOption => {
            let line_end = source[item.span.end..]
                .find('\n')
                .map(|i| item.span.end + i + 1)
                .unwrap_or(source.len());
            let indent_str = "    ".repeat(item.indent);
            let snippet = format!(
                "{indent_str}option(\"New Option\") {{\n{indent_str}    \"Narrator\": \"Branch dialogue.\"\n{indent_str}}}\n"
            );
            let mut out = String::with_capacity(source.len() + snippet.len() + 2);
            out.push_str(&source[..line_end]);
            if line_end == source.len() && !source.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(&snippet);
            out.push_str(&source[line_end..]);
            Some(out)
        }
        _ => None,
    }
}

/// Inserts an `else { ... }` branch right after the `then` block of an `if` / `else if` command
/// (if it does not already have an `else` clause).
pub fn insert_else_into_if(source: &str, item: &CommandItem) -> Option<String> {
    if !matches!(item.fields, CommandFields::If { has_else: false, .. }) {
        return None;
    }
    if item.span.start > item.span.end || item.span.end > source.len() {
        return None;
    }
    let slice_text = &source[item.span.clone()];
    let open_rel = find_top_level_open_brace(slice_text)?;
    let close_rel = find_matching_brace(slice_text, open_rel)?;
    let after_then = item.span.start + close_rel + 1;
    if source[after_then..item.span.end]
        .trim_start()
        .starts_with("else")
    {
        return None;
    }
    let outer_indent = "    ".repeat(item.indent);
    let inner_indent = "    ".repeat(item.indent + 1);
    let else_snippet = format!(
        " else {{\n{inner_indent}\"Narrator\": \"Else branch.\"\n{outer_indent}}}"
    );
    let mut out = String::with_capacity(source.len() + else_snippet.len());
    out.push_str(&source[..after_then]);
    out.push_str(&else_snippet);
    out.push_str(&source[after_then..]);
    Some(out)
}

/// Inserts a new command preset inside the `{ ... }` body of a block command (such as `ChoiceOption`).
pub fn insert_command_into_block(
    source: &str,
    item: &CommandItem,
    preset: NewCommandPreset,
) -> Option<String> {
    insert_snippet_into_block(source, item, preset.snippet())
}

fn insert_snippet_into_block(
    source: &str,
    item: &CommandItem,
    snippet: &str,
) -> Option<String> {
    if item.span.start > item.span.end || item.span.end > source.len() {
        return None;
    }
    let slice_text = &source[item.span.clone()];
    let open_rel = find_top_level_open_brace(slice_text)?;
    let close_rel = find_matching_brace(slice_text, open_rel)?;
    let close_abs = item.span.start + close_rel;
    let insert_pos = source[..close_abs]
        .rfind('\n')
        .map(|i| i + 1)
        .unwrap_or(close_abs);
    let inner_indent = "    ".repeat(item.indent + 1);
    let indented = snippet
        .lines()
        .map(|l| format!("{inner_indent}{l}"))
        .collect::<Vec<_>>()
        .join("\n");

    let mut out = String::with_capacity(source.len() + indented.len() + 4);
    if insert_pos <= item.span.start + open_rel {
        // Single-line `{}` block: expand into multi-line block.
        let outer_indent = "    ".repeat(item.indent);
        out.push_str(&source[..item.span.start + open_rel + 1]);
        out.push('\n');
        out.push_str(&indented);
        out.push('\n');
        out.push_str(&outer_indent);
        out.push_str(&source[close_abs..]);
    } else {
        out.push_str(&source[..insert_pos]);
        out.push_str(&indented);
        out.push('\n');
        out.push_str(&source[insert_pos..]);
    }
    Some(out)
}

/// Removes the command and only removes its lines when no other content shares them.
pub fn delete_command(source: &str, item: &CommandItem) -> Option<String> {
    // Check both the byte range and its UTF-8 boundaries before slicing either line.
    let statement = source.get(item.span.clone())?;
    let Range { mut start, mut end } = item.span.clone();
    let line_start = source[..start].rfind('\n').map_or(0, |i| i + 1);
    let line_end_no_nl = source[end..].find('\n').map_or(source.len(), |i| end + i);
    let line_end_with_nl = line_end_no_nl + usize::from(line_end_no_nl < source.len());
    let before = &source[line_start..start];
    let after = &source[end..line_end_no_nl];
    let after = after.strip_suffix('\r').unwrap_or(after);
    let ws = [' ', '\t'];
    let left = before.trim_end_matches(ws);
    let right = after.trim_start_matches(ws);
    let trailing_comment_or_brace =
        right.starts_with("//") || right.starts_with("/*") || right.starts_with('}');
    let mut replacement = "";

    if left.is_empty() && (right.is_empty() || right.trim_end_matches(ws) == ";") {
        start = line_start;
        end = line_end_with_nl;
    } else if !statement.ends_with(';')
        && let Some(rest) = right.strip_prefix(';')
    {
        // Prefer the following separator so a preceding one can still join siblings.
        end += after.len() - rest.trim_start_matches(ws).len();
    } else if statement.ends_with(';') && !right.is_empty() && !trailing_comment_or_brace {
        // A span that already includes its separator may have another sibling on the right.
        end += after.len() - right.len();
    } else if let Some(prefix) = left.strip_suffix(';') {
        let prefix = prefix.trim_end_matches(ws);
        start = line_start + prefix.len();
        end += after.len() - right.len();
        if !prefix.is_empty() && trailing_comment_or_brace {
            replacement = " ";
        }
    } else if right.is_empty() {
        start = line_start + left.len();
        end += after.len();
    } else if left.is_empty() || before.len() > left.len() {
        // Keep the original indentation or the space after an opening brace.
        end += after.len() - right.len();
    }

    let mut out = String::with_capacity(source.len());
    out.push_str(&source[..start]);
    out.push_str(replacement);
    out.push_str(&source[end..]);
    Some(out)
}

/// Returns whether `item` is an attached continuation clause (`else` / `else if`)
/// that moves with its owning `if` statement rather than independently.
fn is_attached_branch_clause(item: &CommandItem) -> bool {
    matches!(
        item.fields,
        CommandFields::Else
            | CommandFields::If {
                is_else_if: true,
                ..
            }
    )
}

/// Finds the innermost enclosing block command whose byte span strictly contains `items[idx].span`.
fn enclosing_command_owner(items: &[CommandItem], idx: usize) -> Option<usize> {
    let target = &items[idx].span;
    (0..idx)
        .rev()
        .find(|&p| items[p].span.start < target.start && target.end <= items[p].span.end)
}

/// Returns the exclusive index immediately after `items[idx]` and all commands nested inside its span.
pub fn command_subtree_end(items: &[CommandItem], idx: usize) -> usize {
    let Some(item) = items.get(idx) else {
        return idx;
    };
    let end_byte = item.span.end;
    let mut end_idx = idx + 1;
    while end_idx < items.len() && items[end_idx].span.end <= end_byte {
        end_idx += 1;
    }
    end_idx
}

/// Computes all movable direct siblings sharing the same enclosing block as `command_idx`,
/// together with `command_idx`'s position in that sibling list.
///
/// Guarantees every returned sibling occupies a disjoint, line-aligned byte range safely inside
/// its enclosing block (so single-line `{ a; b }` blocks and `else` continuations are never corrupted).
pub fn movable_sibling_indices(
    source: &str,
    items: &[CommandItem],
    command_idx: usize,
) -> Option<(Vec<usize>, usize)> {
    let selected = items.get(command_idx)?;
    if is_attached_branch_clause(selected) {
        return None;
    }
    let owner = enclosing_command_owner(items, command_idx);
    let owner_span = owner.map(|p| items[p].span.clone());

    let mut siblings = Vec::new();
    let mut prev_end = 0usize;
    for (idx, item) in items.iter().enumerate() {
        if is_attached_branch_clause(item) {
            continue;
        }
        if enclosing_command_owner(items, idx) != owner {
            continue;
        }
        if item.span.start > item.span.end || item.span.end > source.len() {
            return None;
        }
        let range = full_lines_range(source, &item.span);
        if let Some(ref pspan) = owner_span
            && (range.start <= pspan.start || range.end > pspan.end)
        {
            return None;
        }
        if !siblings.is_empty() && range.start < prev_end {
            return None;
        }
        prev_end = range.end;
        siblings.push(idx);
    }

    let from_pos = siblings.iter().position(|&i| i == command_idx)?;
    if siblings.len() < 2 {
        return None;
    }
    Some((siblings, from_pos))
}

/// Moves `items[from_idx]` (including any nested child statements in its block) to `target_slot`
/// (`0..=siblings.len()`) within its movable sibling list.
///
/// Returns `(updated_source, new_command_index)`.
pub fn reorder_command_in_siblings(
    source: &str,
    items: &[CommandItem],
    from_idx: usize,
    target_slot: usize,
) -> Option<(String, usize)> {
    let (siblings, from_pos) = movable_sibling_indices(source, items, from_idx)?;
    if target_slot > siblings.len() || target_slot == from_pos || target_slot == from_pos + 1 {
        return None;
    }

    let from_range = full_lines_range(source, &items[from_idx].span);
    let moved_text = &source[from_range.clone()];

    let (out, moved_start_byte) = if target_slot < from_pos {
        let insert_at = full_lines_range(source, &items[siblings[target_slot]].span).start;
        if insert_at > from_range.start {
            return None;
        }
        let mut out = String::with_capacity(source.len() + 2);
        out.push_str(&source[..insert_at]);
        out.push_str(moved_text);
        if !moved_text.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&source[insert_at..from_range.start]);
        out.push_str(&source[from_range.end..]);
        (out, insert_at)
    } else {
        let after_idx = siblings[target_slot - 1];
        let insert_at = full_lines_range(source, &items[after_idx].span).end;
        if from_range.end > insert_at {
            return None;
        }
        let middle = &source[from_range.end..insert_at];
        let mut out = String::with_capacity(source.len() + 2);
        out.push_str(&source[..from_range.start]);
        out.push_str(middle);
        let extra_nl = if !middle.is_empty() && !middle.ends_with('\n') {
            out.push('\n');
            1
        } else {
            0
        };
        let moved_start = from_range.start + middle.len() + extra_nl;
        out.push_str(moved_text);
        out.push_str(&source[insert_at..]);
        (out, moved_start)
    };

    let (reparsed, _) = parse_command_list(&out);
    let new_idx = reparsed
        .iter()
        .position(|it| it.span.start >= moved_start_byte)
        .unwrap_or_else(|| reparsed.len().saturating_sub(1));
    Some((out, new_idx))
}

/// Moves a command up or down by one sibling position (`delta = -1` or `+1`) within its block.
pub fn move_top_level_command(
    source: &str,
    items: &[CommandItem],
    selected_idx: usize,
    delta: isize,
) -> Option<(String, usize)> {
    let (siblings, from_pos) = movable_sibling_indices(source, items, selected_idx)?;
    let target_slot = if delta < 0 {
        let up = (-delta) as usize;
        from_pos.checked_sub(up)?
    } else if delta > 0 {
        let down = delta as usize;
        let slot = from_pos + 1 + down;
        if slot > siblings.len() {
            return None;
        }
        slot
    } else {
        return None;
    };
    reorder_command_in_siblings(source, items, selected_idx, target_slot)
}
