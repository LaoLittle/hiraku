use super::*;

#[derive(Clone, Debug)]
pub(super) enum VisibleRow {
    DeclarationsHeader { count: usize, expanded: bool },
    BlockHeader { block_idx: usize, first_cmd_idx: usize },
    Command(usize),
}

pub(super) fn ensure_cached_blocks<'a>(
    project: &EditorProject,
    sync: &'a mut CommandListSyncState,
) -> &'a [ScriptBlockSpan] {
    if sync.cached_blocks_valid
        && sync.cached_blocks_revision == project.content_revision
        && sync.cached_blocks_expand_ifs == project.expand_all_if_blocks
        && sync.cached_blocks_tab == project.active_tab
    {
        return &sync.cached_blocks;
    }
    sync.cached_blocks = match project.active_doc() {
        Some(doc) if !doc.is_ui_script => extract_script_block_spans(
            &doc.path,
            &doc.source,
            project.expand_all_if_blocks,
            &project.script_may_return,
        ),
        _ => Vec::new(),
    };
    sync.cached_blocks_valid = true;
    sync.cached_blocks_revision = project.content_revision;
    sync.cached_blocks_expand_ifs = project.expand_all_if_blocks;
    sync.cached_blocks_tab = project.active_tab.clone();
    &sync.cached_blocks
}

fn innermost_block_idx(blocks: &[ScriptBlockSpan], line: usize) -> Option<usize> {
    blocks
        .iter()
        .enumerate()
        .filter(|(_, b)| line >= b.start_line && line <= b.end_line)
        .min_by_key(|(_, b)| b.end_line.saturating_sub(b.start_line))
        .map(|(i, _)| i)
}

pub(super) fn leading_declaration_range(commands: &[CommandItem]) -> Option<(usize, usize, usize)> {
    let mut start = None;
    let mut i = 0;
    while i < commands.len() {
        let item = &commands[i];
        if item.indent == 0 && item.kind == CommandKind::Comment {
            i += 1;
            continue;
        }
        if item.indent == 0 && item.kind == CommandKind::Declaration {
            start = Some(i);
        }
        break;
    }
    let decl_start = start?;
    let mut end = decl_start;
    let mut count = 0usize;
    while end < commands.len() {
        let item = &commands[end];
        if item.indent == 0 && item.kind == CommandKind::Declaration {
            count += 1;
            end = command_subtree_end(commands, end);
        } else {
            break;
        }
    }
    (count > 0).then_some((decl_start, end, count))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CommandGroupFrame {
    /// First visible row index (inclusive) covered by this top-level card.
    pub(super) start_row: usize,
    /// Last visible row index (inclusive) covered by this top-level card.
    pub(super) end_row: usize,
    /// True when `start_row` is a `VisibleRow::BlockHeader` row (uses top breathing inset).
    pub(super) has_header_row: bool,
    /// Optional Node Graph block ID (`ScriptBlockSpan::block_id`) associated with this card.
    pub(super) block_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct BranchSeparatorLine {
    /// Visible row index of the `else if` / `else` command header.
    pub(super) row_pos: usize,
    /// Indentation level of the `if / else if / else` chain.
    pub(super) indent: usize,
}

#[derive(Clone, Debug, Default)]
pub(super) struct CommandListGroupLayout {
    /// Depth-0 top-level enclosing cards only (zero Russian-doll nested boxes).
    pub(super) top_frames: Vec<CommandGroupFrame>,
    /// Subtle horizontal branch hairlines above `else if` / `else` rows at any nesting level.
    pub(super) branch_separators: Vec<BranchSeparatorLine>,
    /// Optional Node Graph `blocks` index for structured block opener commands.
    pub(super) graph_badge_for_cmd: Vec<Option<usize>>,
    /// Per-command hidden child count when that command is a collapsed structured block opener.
    pub(super) collapsed_child_counts: Vec<Option<usize>>,
}

/// Returns `true` when `commands[idx]` opens a structured block group (`if`, `while`, `choice`,
/// non-empty `option`, `par`, `seq`, scoped block, or multi-line declaration) that owns indented
/// child statements. `else if` and `else` return `false` because they attach to their leading `if`.
pub(super) fn is_structured_group_start(commands: &[CommandItem], idx: usize) -> bool {
    let Some(item) = commands.get(idx) else {
        return false;
    };
    let has_children = commands
        .get(idx + 1)
        .is_some_and(|next| next.indent > item.indent);
    if !has_children {
        return false;
    }
    match &item.fields {
        CommandFields::If { is_else_if, .. } => !*is_else_if,
        CommandFields::Else => false,
        CommandFields::While { .. }
        | CommandFields::Choice { .. }
        | CommandFields::ChoiceOption { .. }
        | CommandFields::AsyncBlock { .. }
        | CommandFields::ScopedBlock { .. } => true,
        _ => item.kind == CommandKind::Declaration,
    }
}

fn is_if_chain_continuation(item: &CommandItem) -> bool {
    matches!(
        item.fields,
        CommandFields::If {
            is_else_if: true,
            ..
        } | CommandFields::Else
    )
}

/// Computes `(end_cmd_idx_exclusive, branch_cmd_indices)` for a structured group starting at
/// `start_idx`. For an `if` statement, `command_subtree_end` already spans the full AST `if /
/// else if / else` chain; we also collect the direct `else if` / `else` branch rows at
/// `base_indent` so the group frame renders subtle branch separators between them.
pub(super) fn structured_group_cmd_range(commands: &[CommandItem], start_idx: usize) -> (usize, Vec<usize>) {
    let base_indent = commands[start_idx].indent;
    let mut end = command_subtree_end(commands, start_idx);
    let mut branches = Vec::new();
    if matches!(
        commands[start_idx].fields,
        CommandFields::If {
            is_else_if: false,
            ..
        }
    ) {
        // Collect any direct `else if` / `else` continuations already inside `start_idx`'s AST span.
        for c in (start_idx + 1)..end {
            if commands[c].indent == base_indent && is_if_chain_continuation(&commands[c]) {
                branches.push(c);
            }
        }
        // Also extend past any immediately following continuation if spans were separated.
        while end < commands.len()
            && commands[end].indent == base_indent
            && is_if_chain_continuation(&commands[end])
        {
            branches.push(end);
            end = command_subtree_end(commands, end);
        }
    }
    (end, branches)
}

/// Returns the `blocks` index if a top-level straight-line `BlockHeader` should be emitted before
/// `commands[idx]`. Nested commands (`indent > 0`) and structured block openers (`if`, `while`,
/// `choice`, `par`, `seq`, etc.) are grouped directly by nested `CommandGroupFrame`s instead of
/// fragmented CFG `Block #N` headers.
pub(super) fn top_level_block_header_for_cmd(
    commands: &[CommandItem],
    idx: usize,
    blocks: &[ScriptBlockSpan],
    decl_range: Option<(usize, usize, usize)>,
    emitted_blocks: &mut [bool],
) -> Option<usize> {
    if blocks.len() < 2 {
        return None;
    }
    let item = &commands[idx];
    if item.indent > 0 || is_structured_group_start(commands, idx) || is_if_chain_continuation(item)
    {
        return None;
    }
    if decl_range.is_some_and(|(s, e, _)| idx >= s && idx < e) {
        return None;
    }
    let b_idx = innermost_block_idx(blocks, item.line)?;
    if emitted_blocks[b_idx] {
        return None;
    }
    emitted_blocks[b_idx] = true;
    Some(b_idx)
}

/// Returns `Some(end_cmd_exclusive)` if `commands[idx]` is a collapsed structured block whose
/// body should be hidden (auto-expanded whenever `selected_cmd` targets a command inside it).
pub(super) fn collapsed_structured_block_end(
    commands: &[CommandItem],
    idx: usize,
    collapsed_blocks: &BTreeSet<usize>,
    selected_cmd: Option<usize>,
) -> Option<usize> {
    if !is_structured_group_start(commands, idx)
        || !collapsed_blocks.contains(&commands[idx].id)
    {
        return None;
    }
    let (end_cmd, _) = structured_group_cmd_range(commands, idx);
    if end_cmd <= idx + 1 {
        return None;
    }
    if let Some(sel) = selected_cmd
        && commands[(idx + 1)..end_cmd].iter().any(|c| c.id == sel)
    {
        return None;
    }
    Some(end_cmd)
}

pub(super) fn build_visible_rows(
    commands: &[CommandItem],
    analysis: &TaskBindingAnalysis,
    blocks: &[ScriptBlockSpan],
    declarations_expanded: bool,
    collapsed_blocks: &BTreeSet<usize>,
    selected_cmd: Option<usize>,
) -> Vec<VisibleRow> {
    let decl_range = leading_declaration_range(commands);
    let effective_expanded = declarations_expanded
        || decl_range.is_some_and(|(s, e, _)| {
            selected_cmd.is_some_and(|sel| sel >= s && sel < e)
        });
    let mut emitted_blocks = vec![false; blocks.len()];
    let mut out = Vec::with_capacity(commands.len() + blocks.len() + 1);
    let mut idx = 0usize;
    while idx < commands.len() {
        if let Some((decl_start, decl_end, count)) = decl_range
            && idx == decl_start
        {
            out.push(VisibleRow::DeclarationsHeader {
                count,
                expanded: effective_expanded,
            });
            if !effective_expanded {
                idx = decl_end;
                continue;
            }
        }
        if !analysis.folded_consumer_cmds.contains_key(&idx) {
            if let Some(b_idx) = top_level_block_header_for_cmd(
                commands,
                idx,
                blocks,
                decl_range,
                &mut emitted_blocks,
            ) {
                out.push(VisibleRow::BlockHeader {
                    block_idx: b_idx,
                    first_cmd_idx: idx,
                });
            }
            out.push(VisibleRow::Command(idx));
            if let Some(end_cmd) =
                collapsed_structured_block_end(commands, idx, collapsed_blocks, selected_cmd)
            {
                idx = end_cmd;
                continue;
            }
        }
        idx += 1;
    }
    out
}

/// Computes top-level enclosing cards (depth 0 only), subtle internal `else if` / `else` branch
/// hairlines at any nesting depth, inline Node Graph badges, and collapsed child counts.
///
/// Nested scopes (`indent >= 1`) rely on clean continuous vertical block rails + folding chevrons
/// instead of stacked 4-sided boxes, keeping narrow sidebars uncluttered.
pub(super) fn build_command_group_layout(
    commands: &[CommandItem],
    visible_rows: &[VisibleRow],
    blocks: &[ScriptBlockSpan],
    collapsed_blocks: &BTreeSet<usize>,
    selected_cmd: Option<usize>,
) -> CommandListGroupLayout {
    let mut cmd_to_row: Vec<Option<usize>> = vec![None; commands.len()];
    for (r_pos, row) in visible_rows.iter().enumerate() {
        if let VisibleRow::Command(cmd_idx) = *row
            && cmd_idx < cmd_to_row.len()
        {
            cmd_to_row[cmd_idx] = Some(r_pos);
        }
    }

    let mut top_frames: Vec<CommandGroupFrame> = Vec::new();
    let mut top_level_ranges: Vec<(usize, usize)> = Vec::new();

    // 1. Top-level straight-line CFG block cards (only those that emitted a `BlockHeader`).
    if blocks.len() >= 2 {
        for (r_pos, row) in visible_rows.iter().enumerate() {
            let VisibleRow::BlockHeader { block_idx, .. } = *row else {
                continue;
            };
            let Some(span) = blocks.get(block_idx) else {
                continue;
            };
            let mut end_row = r_pos;
            for next_r in (r_pos + 1)..visible_rows.len() {
                match visible_rows[next_r] {
                    VisibleRow::Command(cmd_idx) if commands[cmd_idx].line <= span.end_line => {
                        end_row = next_r;
                    }
                    _ => break,
                }
            }
            top_level_ranges.push((r_pos, end_row));
            top_frames.push(CommandGroupFrame {
                start_row: r_pos,
                end_row,
                has_header_row: true,
                block_id: Some(span.block_id.clone()),
            });
        }
    }

    // 2. Structured blocks:
    //    - Top-level (`indent == 0`, not inside a top-level CFG beat card) gets ONE enclosing card.
    //    - Nested (`indent > 0`) gets NO 4-sided box (clean single vertical rail instead), while
    //      retaining branch hairlines, fold state, and clickable Node Graph badges.
    let mut branch_separators: Vec<BranchSeparatorLine> = Vec::new();
    let mut graph_badge_for_cmd: Vec<Option<usize>> = vec![None; commands.len()];
    let mut collapsed_child_counts: Vec<Option<usize>> = vec![None; commands.len()];

    for cmd_idx in 0..commands.len() {
        let Some(start_row) = cmd_to_row[cmd_idx] else {
            continue;
        };
        if !is_structured_group_start(commands, cmd_idx) {
            continue;
        }
        let (end_cmd, branch_cmds) = structured_group_cmd_range(commands, cmd_idx);

        let matched_block_idx = if blocks.len() >= 2 {
            innermost_block_idx(blocks, commands[cmd_idx].line)
                .filter(|&b| blocks[b].start_line == commands[cmd_idx].line)
        } else {
            None
        };
        if let Some(b_idx) = matched_block_idx {
            graph_badge_for_cmd[cmd_idx] = Some(b_idx);
        }

        if let Some(collapsed_end) =
            collapsed_structured_block_end(commands, cmd_idx, collapsed_blocks, selected_cmd)
        {
            collapsed_child_counts[cmd_idx] = Some(collapsed_end.saturating_sub(cmd_idx + 1));
            if commands[cmd_idx].indent == 0
                && !top_level_ranges
                    .iter()
                    .any(|&(s, e)| start_row >= s && start_row <= e)
            {
                top_frames.push(CommandGroupFrame {
                    start_row,
                    end_row: start_row,
                    has_header_row: false,
                    block_id: matched_block_idx.map(|b| blocks[b].block_id.clone()),
                });
            }
            continue;
        }

        for b_cmd in branch_cmds {
            if let Some(b_row) = cmd_to_row[b_cmd] {
                branch_separators.push(BranchSeparatorLine {
                    row_pos: b_row,
                    indent: commands[cmd_idx].indent,
                });
            }
        }

        if commands[cmd_idx].indent == 0 {
            let mut end_row = start_row;
            for c in (cmd_idx + 1)..end_cmd {
                if let Some(r) = cmd_to_row[c]
                    && r > end_row
                {
                    end_row = r;
                }
            }
            if end_row > start_row
                && !top_level_ranges
                    .iter()
                    .any(|&(s, e)| start_row >= s && end_row <= e)
            {
                top_frames.push(CommandGroupFrame {
                    start_row,
                    end_row,
                    has_header_row: false,
                    block_id: matched_block_idx.map(|b| blocks[b].block_id.clone()),
                });
            }
        }
    }

    top_frames.sort_by_key(|f| f.start_row);
    CommandListGroupLayout {
        top_frames,
        branch_separators,
        graph_badge_for_cmd,
        collapsed_child_counts,
    }
}

pub(super) fn indent_rail_style(owner_kind: CommandKind, is_active_branch: bool) -> (Color, f32) {
    if is_active_branch {
        (colors::ROW_SELECTED_BORDER, 2.0)
    } else if owner_kind == CommandKind::Sequence {
        (colors::CMD_SEQUENCE.with_alpha(0.65), 2.0)
    } else if matches!(
        owner_kind,
        CommandKind::ControlFlow | CommandKind::Choice | CommandKind::ChoiceOption
    ) {
        (command_accent(owner_kind).with_alpha(0.38), 1.5)
    } else {
        (colors::INDENT_GUIDE, 1.0)
    }
}
