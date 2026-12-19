use bevy::feathers::constants::fonts;
use bevy::picking::cursor::EntityCursor;
use bevy::prelude::*;
use bevy::text::FontSourceTemplate;
use bevy::ui::LayoutConfig;
use bevy::window::SystemCursorIcon;
use crate::icons;
use crate::icons::Icon;
use crate::layout::Tooltip;
use crate::model::{BasicBlockKind, EditorProject, GraphNodeData, GraphNodeKind, ScriptDocument};
use crate::model::graph::display_script_name;
use crate::theme::{colors, command_accent};
use super::{
    CARD_PADDING_PX, FOLDER_ROW_BORDER_PX, FOLDER_ROW_INPUT_ANCHOR_SIZE_PX, FOLDER_ROW_PAD_X_PX,
    HEADER_INPUT_ANCHOR_SIZE_PX, INPUT_ANCHOR_BORDER_PX, MAX_COLLAPSED_BADGES,
    MAX_FOLDER_PREVIEW_SCRIPTS,
};
use super::components::{
    BlockCommandPreviewRow, BlockTaskChipButton, FolderScriptItem, GraphInputPortAnchor,
    GraphNodeAnim, GraphNodeCard, GraphOutputPortAnchor, GraphPortDragHandle, GraphPortRowMeta,
    GraphPortalBadge, truncate_portal_label,
};
use super::navigation::{
    on_folder_script_press, on_node_card_out, on_node_card_over, on_node_card_press,
    on_portal_badge_press, on_task_chip_out, on_task_chip_over, on_task_chip_press,
};
use super::shortcuts::{on_port_drag_out, on_port_drag_over, on_port_drag_press, on_port_row_press};

pub(super) fn on_block_cmd_preview_press(
    mut press: On<PointerPress>,
    q_row: Query<&BlockCommandPreviewRow>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(row) = q_row.get(press.event_target()) {
        if project.active_tab.as_deref() != Some(row.script_path.as_str()) {
            project.open_script(&row.script_path);
        }
        project.selected_command = Some(row.cmd_id);
        project.pending_scroll_to_command = Some(row.cmd_id);
        project.select_graph_node(Some(row.block_id.clone()));
        press.propagate(false);
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_graph_node_card(
    commands: &mut Commands,
    node: &GraphNodeData,
    start_pos: Vec2,
    active_script: Option<&str>,
    is_selected: bool,
    is_playing: bool,
    show_call_wires: bool,
    script_doc: Option<&ScriptDocument>,
    selected_cmd: Option<usize>,
    playing_line: Option<usize>,
    input_anchors: &mut std::collections::BTreeMap<(String, Option<String>), (Entity, bool, f32)>,
) -> Entity {
    let border_color = if is_playing {
        colors::GRAPH_NODE_ACTIVE_BORDER
    } else if is_selected {
        colors::GRAPH_NODE_SELECTED_BORDER
    } else {
        colors::GRAPH_NODE_BORDER
    };

    let primary_script = match &node.kind {
        GraphNodeKind::Script { path } => Some(path.clone()),
        GraphNodeKind::Folder { scripts, .. } => scripts.first().cloned(),
        GraphNodeKind::Block { script_path, .. } => Some(script_path.clone()),
    };
    let member_scripts = match &node.kind {
        GraphNodeKind::Script { path } => vec![path.clone()],
        GraphNodeKind::Folder { scripts, .. } => scripts.clone(),
        GraphNodeKind::Block { script_path, .. } => vec![script_path.clone()],
    };
    let folder_name = match &node.kind {
        GraphNodeKind::Folder { folder, .. } => Some(folder.clone()),
        GraphNodeKind::Script { .. } | GraphNodeKind::Block { .. } => None,
    };
    let block_line_range = match &node.kind {
        GraphNodeKind::Block {
            start_line,
            end_line,
            ..
        } => Some((*start_line, *end_line)),
        _ => None,
    };
    let is_folder = folder_name.is_some();
    let card_bg = if is_folder {
        colors::GRAPH_FOLDER_BG
    } else {
        colors::GRAPH_NODE_BG
    };
    let title = node.title.clone();
    let (header_icon, header_icon_color) = match &node.kind {
        GraphNodeKind::Folder { .. } => (
            Icon::Folder,
            if is_playing {
                colors::GRAPH_NODE_ACTIVE_BORDER
            } else {
                colors::PAUSE_AMBER
            },
        ),
        GraphNodeKind::Script { .. } => (
            if is_playing { Icon::Play } else { Icon::FileText },
            if is_playing {
                colors::GRAPH_NODE_ACTIVE_BORDER
            } else if is_selected {
                colors::GRAPH_NODE_SELECTED_BORDER
            } else {
                colors::TEXT_MUTED
            },
        ),
        GraphNodeKind::Block { block_kind, .. } => {
            let (ic, col) = match block_kind {
                BasicBlockKind::Sequence => (Icon::List, colors::TEXT_MUTED),
                BasicBlockKind::Branch => (Icon::GitFork, colors::PAUSE_AMBER),
                BasicBlockKind::Choice => (Icon::GitBranch, colors::PLAY_GREEN),
                BasicBlockKind::Loop => (Icon::Repeat, colors::CALL_CYAN),
                BasicBlockKind::Exit => (Icon::LogOut, colors::GRAPH_NODE_SELECTED_BORDER),
            };
            (
                if is_playing { Icon::Play } else { ic },
                if is_playing {
                    colors::GRAPH_NODE_ACTIVE_BORDER
                } else {
                    col
                },
            )
        }
    };
    let desc = match &node.kind {
        GraphNodeKind::Folder { .. } => format!("{} · double-click", node.description),
        GraphNodeKind::Script { .. } => {
            if node.description.is_empty() {
                "double-click for blocks".to_string()
            } else {
                node.description.clone()
            }
        }
        GraphNodeKind::Block { .. } => node.description.clone(),
    };
    let node_id = node.id.clone();
    let card_border_px = if is_playing || is_selected { 2.0 } else { 1.0 };

    let header_anchor = commands
        .spawn((
            Node {
                width: px(HEADER_INPUT_ANCHOR_SIZE_PX),
                height: px(HEADER_INPUT_ANCHOR_SIZE_PX),
                display: Display::Flex,
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                border: UiRect::all(px(INPUT_ANCHOR_BORDER_PX)),
                border_radius: BorderRadius::all(px(5)),
                flex_shrink: 0.0,
                ..default()
            },
            LayoutConfig {
                use_rounding: false,
            },
            BackgroundColor(colors::GRAPH_BG),
            BorderColor::all(border_color),
            GraphInputPortAnchor {
                node_id: node_id.clone(),
                script_path: None,
            },
        ))
        .id();
    input_anchors.insert((node_id.clone(), None), (header_anchor, false, card_border_px));

    let header_row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(6),
            }
            Children [
                @{icons::icon(header_icon, 13.0, header_icon_color)}
                --
                Text({title})
                Node {
                    flex_grow: 1.0,
                    min_width: px(0),
                }
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(13.0),
                }
                TextColor({colors::TEXT_PRIMARY})
            ]
        })
        .id();
    commands
        .entity(header_row)
        .insert_children(0, &[header_anchor]);

    let card = commands
        .spawn_scene(bsn! {
            Node {
                position_type: PositionType::Absolute,
                left: px({start_pos.x}),
                top: px({start_pos.y}),
                width: px(236),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                row_gap: px(5),
                padding: UiRect::all(px(CARD_PADDING_PX)),
                border: UiRect::all(px(card_border_px)),
                border_radius: BorderRadius::all(px(7)),
            }
            BackgroundColor({card_bg})
            BorderColor::all(border_color)
            GraphNodeCard {
                node_id: {node_id.clone()},
                primary_script: {primary_script},
                member_scripts: {member_scripts},
                folder_name: {folder_name},
                block_line_range: {block_line_range},
                is_folder: {is_folder},
                is_selected: {is_selected},
                is_playing: {is_playing},
            }
            GraphNodeAnim {
                current: {start_pos},
                target: {node.position},
            }
            EntityCursor::System(SystemCursorIcon::Grab)
            on(on_node_card_press)
            on(on_node_card_over)
            on(on_node_card_out)
            Children [
                Text({desc})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(11.0),
                }
                TextColor({colors::TEXT_MUTED})
            ]
        })
        .id();
    commands.entity(card).insert_children(0, &[header_row]);

    // Level-3 Basic Block compact Command List preview (up to 5 interactive mini-rows).
    // When executing inside this block, centers the preview window around the live playing command.
    if let GraphNodeKind::Block {
        script_path,
        start_line,
        end_line,
        preview_lines,
        ..
    } = &node.kind
    {
        let block_cmds: Vec<&crate::model::CommandItem> = script_doc
            .map(|doc| {
                doc.commands
                    .iter()
                    .filter(|c| {
                        c.line >= *start_line
                            && c.line <= *end_line
                            && !doc.task_analysis.folded_consumer_cmds.contains_key(&c.id)
                    })
                    .collect()
            })
            .unwrap_or_default();

        if !block_cmds.is_empty() {
            const MAX_BLOCK_PREVIEW_ROWS: usize = 5;
            let playing_pos = if is_playing {
                playing_line.and_then(|line| {
                    block_cmds
                        .iter()
                        .enumerate()
                        .filter(|(_, c)| c.line <= line)
                        .max_by_key(|(_, c)| c.line)
                        .map(|(pos, _)| pos)
                })
            } else {
                None
            };
            let total = block_cmds.len();
            let (win_start, win_end) = if total <= MAX_BLOCK_PREVIEW_ROWS {
                (0, total)
            } else if let Some(p_pos) = playing_pos {
                let half = MAX_BLOCK_PREVIEW_ROWS / 2;
                let s = p_pos
                    .saturating_sub(half)
                    .min(total - MAX_BLOCK_PREVIEW_ROWS);
                (s, s + MAX_BLOCK_PREVIEW_ROWS)
            } else {
                (0, MAX_BLOCK_PREVIEW_ROWS)
            };
            let hidden_above = win_start;
            let hidden_below = total.saturating_sub(win_end);

            let preview_box = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        row_gap: px(2),
                        padding: UiRect::axes(px(5), px(4)),
                        border_radius: BorderRadius::all(px(4)),
                        overflow: Overflow::clip(),
                    }
                    BackgroundColor({colors::GRAPH_BG.with_alpha(0.75)})
                })
                .id();

            if hidden_above > 0 {
                let first_id = block_cmds[0].id;
                let above_lbl = commands
                    .spawn_scene(bsn! {
                        Node {
                            width: percent(100),
                            padding: UiRect::horizontal(px(4)),
                        }
                        BlockCommandPreviewRow {
                            script_path: {script_path.clone()},
                            block_id: {node.id.clone()},
                            cmd_id: {first_id},
                        }
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_block_cmd_preview_press)
                        Children [
                            Text({format!("… +{hidden_above} earlier")})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::REGULAR),
                                font_size: FontSize::Px(9.5),
                            }
                            TextColor({colors::TEXT_MUTED})
                            TextLayout { linebreak: LineBreak::NoWrap }
                            Pickable::IGNORE
                        ]
                    })
                    .id();
                commands.entity(preview_box).add_child(above_lbl);
            }

            for (slice_pos, cmd) in block_cmds[win_start..win_end].iter().enumerate() {
                let abs_pos = win_start + slice_pos;
                let row_is_playing = playing_pos == Some(abs_pos);
                let row_is_selected = selected_cmd == Some(cmd.id);
                let accent = command_accent(cmd.kind);
                let glyph = icons::command_icon(cmd.kind);
                let summary_text = truncate_portal_label(&cmd.summary, 28);
                let row_bg = if row_is_playing {
                    colors::ROW_PLAYING_BG
                } else if row_is_selected {
                    colors::ROW_SELECTED_BG.with_alpha(0.7)
                } else {
                    Color::NONE
                };
                let text_col = if row_is_playing {
                    colors::ROW_PLAYING_BORDER
                } else {
                    colors::TEXT_PRIMARY.with_alpha(0.90)
                };
                let row_ent = commands
                    .spawn_scene(bsn! {
                        Node {
                            width: percent(100),
                            height: px(18),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            column_gap: px(5),
                            padding: UiRect::horizontal(px(4)),
                            border_radius: BorderRadius::all(px(3)),
                            overflow: Overflow::clip(),
                        }
                        BackgroundColor({row_bg})
                        BlockCommandPreviewRow {
                            script_path: {script_path.clone()},
                            block_id: {node.id.clone()},
                            cmd_id: {cmd.id},
                        }
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_block_cmd_preview_press)
                        Children [
                            @{icons::icon(glyph, 10.5, accent)}
                            --
                            Text({summary_text})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::REGULAR),
                                font_size: FontSize::Px(10.0),
                            }
                            TextColor({text_col})
                            TextLayout { linebreak: LineBreak::NoWrap }
                            Pickable::IGNORE
                        ]
                    })
                    .id();
                commands.entity(preview_box).add_child(row_ent);
            }

            if hidden_below > 0 {
                let next_id = block_cmds[win_end].id;
                let more_lbl = commands
                    .spawn_scene(bsn! {
                        Node {
                            width: percent(100),
                            padding: UiRect::axes(px(4), px(1)),
                        }
                        BlockCommandPreviewRow {
                            script_path: {script_path.clone()},
                            block_id: {node.id.clone()},
                            cmd_id: {next_id},
                        }
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_block_cmd_preview_press)
                        Children [
                            Text({format!("… +{hidden_below} more commands")})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::REGULAR),
                                font_size: FontSize::Px(9.5),
                            }
                            TextColor({colors::TEXT_MUTED})
                            TextLayout { linebreak: LineBreak::NoWrap }
                            Pickable::IGNORE
                        ]
                    })
                    .id();
                commands.entity(preview_box).add_child(more_lbl);
            }
            commands.entity(card).add_child(preview_box);
        } else if !preview_lines.is_empty() {
            let preview_box = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        row_gap: px(2),
                        padding: UiRect::axes(px(7), px(5)),
                        border_radius: BorderRadius::all(px(4)),
                        overflow: Overflow::clip(),
                    }
                    BackgroundColor({colors::GRAPH_BG.with_alpha(0.75)})
                    Pickable::IGNORE
                })
                .id();
            for line in preview_lines {
                let lbl = commands
                    .spawn_scene(bsn! {
                        Text({line.clone()})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(10.0),
                        }
                        TextColor({colors::TEXT_PRIMARY.with_alpha(0.88)})
                        TextLayout { linebreak: LineBreak::NoWrap }
                        Pickable::IGNORE
                    })
                    .id();
                commands.entity(preview_box).add_child(lbl);
            }
            commands.entity(card).add_child(preview_box);
        }
    }

    // Level-3 cross-block deferred async task chips (`↗ #1` producer, `⏳ #1` consumer).
    // Hovering a chip reveals the dashed cyan Bezier arc; clicking jumps to the paired block/line.
    if !node.task_chips.is_empty() {
        let chip_row = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    flex_wrap: FlexWrap::Wrap,
                    column_gap: px(4),
                    row_gap: px(3),
                    margin: UiRect::top(px(2)),
                }
            })
            .id();
        for chip in &node.task_chips {
            let color = crate::model::task_color(chip.color_index);
            let label = if chip.is_producer {
                format!("\u{2197} {} {}", chip.tag, chip.handle)
            } else {
                format!("\u{23F3} {} {}", chip.tag, chip.handle)
            };
            let tip = if chip.is_producer {
                "Deferred async task start — hover to trace arc, click to jump to await"
            } else {
                "Deferred async await — hover to trace arc, click to jump to task start"
            };
            let pill = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(5), px(1)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(3)),
                    }
                    BackgroundColor({color.with_alpha(0.18)})
                    BorderColor::all(color.with_alpha(0.65))
                    BlockTaskChipButton {
                        handle: {chip.handle.clone()},
                        paired_block_id: {chip.paired_block_id.clone()},
                        paired_cmd_idx: {chip.paired_cmd_idx},
                    }
                    Tooltip(tip)
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_task_chip_over)
                    on(on_task_chip_out)
                    on(on_task_chip_press)
                    Children [
                        Text({label})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(9.5),
                        }
                        TextColor({color})
                        TextLayout { linebreak: LineBreak::NoWrap }
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(chip_row).add_child(pill);
        }
        commands.entity(card).add_child(chip_row);
    }

    // Folder scripts preview (capped to MAX_FOLDER_PREVIEW_SCRIPTS so 60-script chapters stay
    // compact & non-overlapping; double-click card to drill into the full folder subgraph).
    if let GraphNodeKind::Folder { scripts, .. } = &node.kind {
        let mut ordered: Vec<&String> = Vec::with_capacity(scripts.len());
        // Prioritize active script and `entry.hks` at the top of the preview.
        if let Some(act) = active_script
            && let Some(s) = scripts.iter().find(|p| p.as_str() == act)
        {
            ordered.push(s);
        }
        if let Some(entry) = scripts.iter().find(|p| {
            std::path::Path::new(p)
                .file_stem()
                .and_then(|st| st.to_str())
                .is_some_and(|st| st.eq_ignore_ascii_case("entry"))
        }) && !ordered.contains(&entry)
        {
            ordered.push(entry);
        }
        for s in scripts {
            if !ordered.contains(&s) {
                ordered.push(s);
            }
        }
        let preview_count = ordered.len().min(MAX_FOLDER_PREVIEW_SCRIPTS);
        for script_path in &ordered[..preview_count] {
            let is_active = active_script == Some(script_path.as_str());
            let label = display_script_name(script_path);
            let row_anchor = commands
                .spawn((
                    Node {
                        width: px(FOLDER_ROW_INPUT_ANCHOR_SIZE_PX),
                        height: px(FOLDER_ROW_INPUT_ANCHOR_SIZE_PX),
                        display: Display::Flex,
                        justify_content: JustifyContent::Center,
                        align_items: AlignItems::Center,
                        border: UiRect::all(px(INPUT_ANCHOR_BORDER_PX)),
                        border_radius: BorderRadius::all(px(4)),
                        flex_shrink: 0.0,
                        ..default()
                    },
                    LayoutConfig {
                        use_rounding: false,
                    },
                    BackgroundColor(colors::GRAPH_BG),
                    BorderColor::all(colors::PLAY_GREEN),
                    GraphInputPortAnchor {
                        node_id: node_id.clone(),
                        script_path: Some((*script_path).clone()),
                    },
                ))
                .id();
            input_anchors.insert(
                (node_id.clone(), Some((*script_path).clone())),
                (row_anchor, true, card_border_px),
            );
            let row_label_box = commands
                .spawn_scene(bsn! {
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(6),
                    }
                    Children [
                        Text({label})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(11.5),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                    ]
                })
                .id();
            commands
                .entity(row_label_box)
                .insert_children(0, &[row_anchor]);
            let script_row = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::SpaceBetween,
                        padding: UiRect::axes(px(FOLDER_ROW_PAD_X_PX), px(4)),
                        border: UiRect::all(px(FOLDER_ROW_BORDER_PX)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BackgroundColor({if is_active { colors::ROW_SELECTED_BG } else { colors::GRAPH_PORT_BG }})
                    BorderColor::all(if is_active { colors::ROW_SELECTED_BORDER } else { colors::PANEL_BORDER })
                    FolderScriptItem {
                        script_path: {(*script_path).clone()},
                    }
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_folder_script_press)
                })
                .id();
            commands.entity(script_row).add_child(row_label_box);
            commands.entity(card).add_child(script_row);
        }
        let remaining = scripts.len().saturating_sub(preview_count);
        if remaining > 0 {
            let more_row = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::Center,
                        padding: UiRect::axes(px(6), px(3)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BackgroundColor({colors::GRAPH_BG.with_alpha(0.65)})
                    Pickable::IGNORE
                    Children [
                        Text({format!("+{remaining} more scripts (double-click)")})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(10.0),
                        }
                        TextColor({colors::TEXT_MUTED})
                    ]
                })
                .id();
            commands.entity(card).add_child(more_row);
        }
    }

    // Outgoing transition port rows.
    // Collapsed portal/call badges are capped to MAX_COLLAPSED_BADGES so hub scripts don't balloon.
    let mut rendered_collapsed_badges = 0usize;
    let mut hidden_collapsed_badges = 0usize;
    for port in &node.outgoing_ports {
        let cond_text = port.condition_summary.clone().unwrap_or_default();
        let has_cond = !cond_text.is_empty();
        let via_text = if port.via_calls.is_empty() {
            String::new()
        } else {
            format!("via: {}", port.via_calls.join(", "))
        };
        let has_via = !via_text.is_empty();

        // Render entry/portal hubs AND collapsed `story.call` ports as clickable compact badges.
        // Unconnected ports & sequential call-chain hops ALWAYS keep their live draggable output port dot.
        if !port.is_unconnected
            && (port.is_entry_target || (port.is_call && !port.is_sequence_chain && !show_call_wires))
        {
            if rendered_collapsed_badges >= MAX_COLLAPSED_BADGES {
                hidden_collapsed_badges += 1;
                continue;
            }
            rendered_collapsed_badges += 1;
            let badge_text = if port.is_call {
                format!("call {}", port.target_label)
            } else {
                format!("goto {}", port.target_label)
            };
            let badge_glyph = if port.is_call {
                Icon::CornerUpRight
            } else {
                Icon::ExternalLink
            };
            let badge_accent = if port.is_call {
                colors::CALL_CYAN
            } else if port.conditional {
                colors::PLAY_GREEN
            } else {
                colors::TEXT_MUTED
            };
            let badge_border = if port.is_call {
                colors::CALL_CYAN.with_alpha(0.35)
            } else if port.conditional {
                colors::PLAY_GREEN.with_alpha(0.35)
            } else {
                colors::PANEL_BORDER
            };
            let badge_row = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::SpaceBetween,
                        column_gap: px(6),
                        padding: UiRect::axes(px(7), px(4)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BackgroundColor({colors::GRAPH_PORT_BG})
                    BorderColor::all(badge_border)
                    GraphPortalBadge {
                        target_node_id: {port.target_node_id.clone()},
                        target_script: {port.target_script.clone()},
                    }
                    Tooltip("Jump to Target Script")
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_portal_badge_press)
                    Children [
                        Node {
                            flex_grow: 1.0,
                            min_width: px(0),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Column,
                            align_items: AlignItems::End,
                            row_gap: px(2),
                        }
                        Pickable::IGNORE
                        Children [
                            Node {
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                align_items: AlignItems::Center,
                                column_gap: px(4),
                            }
                            Pickable::IGNORE
                            Children [
                                @{icons::icon(badge_glyph, 11.0, badge_accent)}
                                --
                                Text({badge_text})
                                TextFont {
                                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                                    font_size: FontSize::Px(11.0),
                                }
                                TextColor({badge_accent})
                                Pickable::IGNORE
                            ]
                            --
                            Text({cond_text})
                            Node {
                                display: {if has_cond { Display::Flex } else { Display::None }},
                            }
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::REGULAR),
                                font_size: FontSize::Px(10.0),
                            }
                            TextColor({colors::TEXT_COMMENT})
                            Pickable::IGNORE
                            --
                            Text({via_text})
                            Node {
                                display: {if has_via { Display::Flex } else { Display::None }},
                            }
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::MONO),
                                font_size: FontSize::Px(9.5),
                            }
                            TextColor({colors::CALL_CYAN.with_alpha(0.8)})
                            Pickable::IGNORE
                        ]
                    ]
                })
                .id();
            // In Level-3 Script CFG blocks, attach a live right-side output dot so a fading exit wire
            // radiates outward from this external script portal.
            if matches!(node.kind, GraphNodeKind::Block { .. }) {
                let exit_dot = commands
                    .spawn_scene(bsn! {
                        Node {
                            width: px(9),
                            height: px(9),
                            flex_shrink: 0.0,
                            border: UiRect::all(px(1.5)),
                            border_radius: BorderRadius::all(px(5)),
                        }
                        BackgroundColor({colors::GRAPH_BG})
                        BorderColor::all(badge_accent)
                        GraphOutputPortAnchor {
                            node_id: {node_id.clone()},
                            port_index: {port.port_index},
                        }
                        Pickable::IGNORE
                    })
                    .id();
                commands.entity(badge_row).add_child(exit_dot);
            }
            commands.entity(card).add_child(badge_row);
            continue;
        }

        let dot_color = if port.is_unconnected {
            if port.is_call {
                colors::CALL_CYAN
            } else {
                colors::PAUSE_AMBER
            }
        } else if port.is_call {
            colors::CALL_CYAN
        } else if port.conditional {
            colors::PLAY_GREEN
        } else {
            colors::TEXT_MUTED
        };
        let target_text = if port.is_unconnected {
            if port.is_call {
                "call (drag to connect)".to_string()
            } else {
                "-> (drag to connect)".to_string()
            }
        } else if port.is_sequence_chain {
            format!("-> {}", port.target_label)
        } else if port.is_call {
            format!("call {}", port.target_label)
        } else {
            format!("-> {}", port.target_label)
        };
        let label_color = if port.is_unconnected {
            dot_color
        } else {
            colors::TEXT_PRIMARY
        };
        let row_bg = if port.is_unconnected {
            dot_color.with_alpha(0.08)
        } else {
            colors::GRAPH_PORT_BG
        };
        let row_tooltip = if port.is_unconnected {
            "Drag to target node to connect | Right-click: Port menu"
        } else {
            "Drag dot: Reconnect | Click: Jump to line | Right-click: Wire menu | Alt+Click: Unlink"
        };
        let is_unconnected = port.is_unconnected;
        let port_index = port.port_index;
        let source_line = port.source_line;
        let is_call = port.is_call;
        let row_border_px = if is_unconnected { 1.0 } else { 0.0 };
        let row_border_color = if is_unconnected {
            dot_color.with_alpha(0.45)
        } else {
            Color::NONE
        };
        let row_cursor = if is_unconnected {
            SystemCursorIcon::Crosshair
        } else {
            SystemCursorIcon::Pointer
        };
        let dot_size = if is_unconnected { 11.0 } else { 10.0 };
        let dot_radius = dot_size * 0.5;

        let port_row = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    column_gap: px(6),
                    padding: UiRect::axes(px(7), px(4)),
                    border: UiRect::all(px(row_border_px)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({row_bg})
                BorderColor::all(row_border_color)
                GraphPortRowMeta {
                    source_script: {port.source_script.clone()},
                    source_node_id: {node_id.clone()},
                    port_index: {port_index},
                    source_line: {source_line},
                    target_script: {port.target_script.clone()},
                    target_node_id: {port.target_node_id.clone()},
                    is_call: {is_call},
                    is_unconnected: {is_unconnected},
                }
                Tooltip({row_tooltip})
                EntityCursor::System({row_cursor})
                on(on_port_row_press)
                Children [
                    Node {
                        flex_grow: 1.0,
                        min_width: px(0),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        align_items: AlignItems::End,
                        row_gap: px(2),
                    }
                    Pickable::IGNORE
                    Children [
                        Text({target_text})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(11.5),
                        }
                        TextColor({label_color})
                        Pickable::IGNORE
                        --
                        Text({cond_text})
                        Node {
                            display: {if has_cond { Display::Flex } else { Display::None }},
                        }
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(10.0),
                        }
                        TextColor({colors::TEXT_MUTED})
                        Pickable::IGNORE
                        --
                        Text({via_text})
                        Node {
                            display: {if has_via { Display::Flex } else { Display::None }},
                        }
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(9.5),
                        }
                        TextColor({colors::CALL_CYAN.with_alpha(0.8)})
                        Pickable::IGNORE
                    ]
                    --
                    Node {
                        width: px(dot_size),
                        height: px(dot_size),
                        flex_shrink: 0.0,
                        border: UiRect::all(px(1.8)),
                        border_radius: BorderRadius::all(px(dot_radius)),
                    }
                    BackgroundColor({colors::GRAPH_BG})
                    BorderColor::all(dot_color)
                    GraphOutputPortAnchor {
                        node_id: {node_id.clone()},
                        port_index: {port_index},
                    }
                    GraphPortDragHandle {
                        source_script: {port.source_script.clone()},
                        source_node_id: {node_id.clone()},
                        port_index: {port_index},
                        source_line: {source_line},
                        is_call: {is_call},
                        base_border: {dot_color},
                    }
                    Tooltip("Drag to connect / reconnect this Goto/Call port")
                    EntityCursor::System(SystemCursorIcon::Crosshair)
                    on(on_port_drag_press)
                    on(on_port_drag_over)
                    on(on_port_drag_out)
                ]
            })
            .id();

        commands.entity(card).add_child(port_row);
    }

    if hidden_collapsed_badges > 0 {
        let overflow_badge = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::End,
                    padding: UiRect::axes(px(7), px(3)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({colors::GRAPH_BG.with_alpha(0.65)})
                Pickable::IGNORE
                Children [
                    Text({format!("+{hidden_collapsed_badges} more calls / portals")})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                ]
            })
            .id();
        commands.entity(card).add_child(overflow_badge);
    }

    card
}
