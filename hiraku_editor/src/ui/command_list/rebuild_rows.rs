use super::*;

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(super) fn rebuild_command_list_on_change(
    workspace_tab: Option<Res<WorkbenchWorkspaceTab>>,
    mut project: ResMut<EditorProject>,
    runtime_status: Option<Res<RuntimeControlStatus>>,
    mut sync: ResMut<CommandListSyncState>,
    q_tabs: Query<Entity, With<ScriptTabBarContainer>>,
    mut q_scroll: Query<(&ComputedNode, &mut ScrollPosition), With<CommandListScrollArea>>,
    q_body: Query<Entity, With<CommandListBody>>,
    mut q_row_buttons: Query<
        (&mut CommandRowButton, &mut BackgroundColor, &mut BorderColor),
        Without<CommandRowIndentGuide>,
    >,
    mut q_line_labels: Query<
        (&CommandRowLineLabel, &mut Text, &mut TextColor),
        Without<CommandRowSummaryLabel>,
    >,
    mut q_summary_labels: Query<
        (&CommandRowSummaryLabel, &mut Text),
        Without<CommandRowLineLabel>,
    >,
    mut q_indent_guides: Query<
        (&CommandRowIndentGuide, &mut BackgroundColor, &mut Node),
        Without<CommandRowButton>,
    >,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    if workspace_tab.as_deref().copied().unwrap_or(WorkbenchWorkspaceTab::Story)
        != WorkbenchWorkspaceTab::Story
    {
        return;
    }
    if let Some(active_path) = project.active_tab.clone()
        && let Some(doc) = project.documents.get_mut(&active_path)
        && !doc.parsed
    {
        doc.ensure_parsed();
    }
    let rt_seeking = runtime_status.as_deref().is_some_and(|s| s.seeking);
    let rt_script = runtime_status
        .as_deref()
        .and_then(|s| s.current_script.as_deref());
    let rt_line = runtime_status.as_deref().and_then(|s| s.current_line);

    // Only track the playing command when the live preview matches current edits and
    // is executing the active tab (hold steady without flickering while seeking silently).
    let playing_cmd_id = if rt_seeking {
        sync.last_playing_cmd
    } else if !project.is_preview_outdated()
        && rt_script == project.active_tab.as_deref()
    {
        project.active_doc().and_then(|doc| {
            rt_line.and_then(|line| {
                doc.commands
                    .iter()
                    .filter(|c| c.line <= line)
                    .max_by_key(|c| c.line)
                    .map(|c| c.id)
            })
        })
    } else {
        None
    };

    // Reset scroll position when switching tabs, honor block-click jump requests,
    // and clamp strictly to valid content bounds.
    let pending_scroll_cmd = if project.pending_scroll_to_command.is_some() {
        project.pending_scroll_to_command.take()
    } else {
        None
    };
    let tab_changed = sync.last_active_tab != project.active_tab;
    if tab_changed {
        sync.declarations_expanded = false;
        if !sync.collapsed_blocks.is_empty() {
            sync.collapsed_blocks.clear();
            sync.fold_revision = sync.fold_revision.wrapping_add(1);
            sync.cached_metrics_valid = false;
        }
    }
    // Auto-expand any collapsed block enclosing the active selection or jump target so jumping
    // from Graph / Search / Playback always reveals the target command.
    if let Some(target_sel) = pending_scroll_cmd.or(project.selected_command)
        && !sync.collapsed_blocks.is_empty()
        && let Some(doc) = project.active_doc()
    {
        let mut revealed = false;
        let to_check: Vec<usize> = sync.collapsed_blocks.iter().copied().collect();
        for opener_id in to_check {
            if let Some(pos) = doc.commands.iter().position(|c| c.id == opener_id)
                && is_structured_group_start(&doc.commands, pos)
            {
                let (end_cmd, _) = structured_group_cmd_range(&doc.commands, pos);
                if doc.commands[(pos + 1)..end_cmd]
                    .iter()
                    .any(|c| c.id == target_sel)
                {
                    sync.collapsed_blocks.remove(&opener_id);
                    revealed = true;
                }
            }
        }
        if revealed {
            sync.fold_revision = sync.fold_revision.wrapping_add(1);
            sync.cached_metrics_valid = false;
        }
    }
    let (total_rows, pitch, extra_h) = cached_active_list_metrics(&project, &mut sync);
    let (scroll_y, viewport_h) = if let Ok((computed, mut scroll_pos)) = q_scroll.single_mut() {
        let vp_h = (computed.size().y * computed.inverse_scale_factor() - 12.0).max(120.0);
        let max_scroll = compute_max_scroll_y(total_rows, pitch, vp_h, extra_h);
        if let Some(target_cmd_id) = pending_scroll_cmd {
            let cached_blocks = ensure_cached_blocks(&project, &mut sync).to_vec();
            let target_row = project
                .active_doc()
                .and_then(|doc| {
                    let analysis = &doc.task_analysis;
                    let visible = build_visible_rows(
                        &doc.commands,
                        analysis,
                        &cached_blocks,
                        sync.declarations_expanded,
                        &sync.collapsed_blocks,
                        Some(target_cmd_id),
                    );
                    let effective_id = analysis
                        .folded_consumer_cmds
                        .get(&target_cmd_id)
                        .copied()
                        .unwrap_or(target_cmd_id);
                    visible
                        .iter()
                        .position(|r| matches!(r, VisibleRow::Command(id) if *id == effective_id))
                })
                .unwrap_or(0);
            let target_y = ((target_row as f32) * pitch - vp_h * 0.25).clamp(0.0, max_scroll);
            scroll_pos.y = target_y;
            sync.last_cull_row_count = usize::MAX;
            redraw.write(RequestRedraw);
        } else if tab_changed {
            scroll_pos.y = 0.0;
        } else if scroll_pos.y > max_scroll {
            scroll_pos.y = max_scroll;
        } else if scroll_pos.y < 0.0 {
            scroll_pos.y = 0.0;
        }
        (scroll_pos.y, vp_h)
    } else {
        (0.0, 600.0)
    };
    let (first_visible, last_visible, window_bucket) =
        compute_virtual_window(total_rows, scroll_y, viewport_h, pitch);

    if sync.last_revision == project.revision
        && sync.last_playing_cmd == playing_cmd_id
        && sync.last_window_bucket == window_bucket
        && sync.last_declarations_expanded == sync.declarations_expanded
        && sync.last_fold_revision == sync.fold_revision
        && sync.last_expand_all_ifs == project.expand_all_if_blocks
        && sync.last_selected_graph_node == project.selected_graph_node
    {
        return;
    }
    let Ok(tabs_entity) = q_tabs.single() else {
        return;
    };
    let Ok(body_entity) = q_body.single() else {
        return;
    };
    let eff_decl_expanded = effective_declarations_expanded(&project, sync.declarations_expanded);
    let can_patch_in_place = sync.last_revision != 0
        && sync.last_content_revision == project.content_revision
        && sync.last_window_bucket == window_bucket
        && sync.last_declarations_expanded == sync.declarations_expanded
        && sync.last_effective_decl_expanded == eff_decl_expanded
        && sync.last_fold_revision == sync.fold_revision
        && sync.last_expand_all_ifs == project.expand_all_if_blocks
        && sync.last_selected_graph_node == project.selected_graph_node
        && project.search_query.trim().is_empty()
        && project.active_doc().is_some();

    let need_tabs_rebuild = sync.last_content_revision != project.content_revision;
    sync.last_revision = project.revision;
    sync.last_content_revision = project.content_revision;
    sync.last_playing_cmd = playing_cmd_id;
    sync.last_window_bucket = window_bucket;
    sync.last_active_tab = project.active_tab.clone();
    sync.last_declarations_expanded = sync.declarations_expanded;
    sync.last_effective_decl_expanded = eff_decl_expanded;
    sync.last_fold_revision = sync.fold_revision;
    sync.last_expand_all_ifs = project.expand_all_if_blocks;
    sync.last_selected_graph_node = project.selected_graph_node.clone();
    redraw.write(RequestRedraw);

    // Fast path: when only command selection or the active playing line changed, update
    // existing row backgrounds, borders, line-number gutters, and indent guides in-place
    // instead of despawning and respawning the entire Command List and Tab Bar.
    if can_patch_in_place {
        let selected_child_indent: Option<(usize, usize, usize)> =
            project.active_doc().and_then(|doc| {
                project.selected_command.and_then(|sel_id| {
                    let parent_pos = doc.commands.iter().position(|c| c.id == sel_id)?;
                    let parent_indent = doc.commands[parent_pos].indent;
                    let mut end_pos = parent_pos + 1;
                    while end_pos < doc.commands.len()
                        && doc.commands[end_pos].indent > parent_indent
                    {
                        end_pos += 1;
                    }
                    (end_pos > parent_pos + 1)
                        .then_some((parent_pos + 1, end_pos, parent_indent + 1))
                })
            });

        for (mut row_btn, mut bg, mut border) in &mut q_row_buttons {
            let selected = project.selected_command == Some(row_btn.command_index);
            let playing = playing_cmd_id == Some(row_btn.command_index);
            if row_btn.selected != selected || row_btn.playing != playing {
                row_btn.selected = selected;
                row_btn.playing = playing;
                bg.0 = if selected {
                    colors::ROW_SELECTED_BG
                } else if playing {
                    colors::ROW_PLAYING_BG
                } else if row_btn.is_invalid_await {
                    Color::srgba(0.45, 0.12, 0.12, 0.25)
                } else {
                    Color::NONE
                };
                *border = BorderColor::all(if playing {
                    colors::ROW_PLAYING_BORDER
                } else if selected {
                    colors::ROW_SELECTED_BORDER
                } else if row_btn.is_invalid_await {
                    colors::ERROR_RED.with_alpha(0.6)
                } else {
                    Color::NONE
                });
            }
        }

        for (label, mut text, mut color) in &mut q_line_labels {
            let playing = playing_cmd_id == Some(label.command_index);
            let desired_text = if playing {
                format!(">{:>2}", label.line)
            } else {
                format!("{:>3}", label.line)
            };
            if text.0 != desired_text {
                text.0 = desired_text;
            }
            let desired_color = if playing {
                colors::ROW_PLAYING_BORDER
            } else {
                colors::TEXT_MUTED
            };
            if color.0 != desired_color {
                color.0 = desired_color;
            }
        }

        for (guide, mut bg, mut node) in &mut q_indent_guides {
            let is_active_branch = selected_child_indent.is_some_and(|(s, e, lvl)| {
                guide.command_index >= s && guide.command_index < e && guide.level == lvl
            });
            if guide.owner_kind == CommandKind::Parallel {
                let desired_color = if is_active_branch {
                    colors::CMD_PARALLEL
                } else {
                    colors::CMD_PARALLEL.with_alpha(0.55)
                };
                if bg.0 != desired_color {
                    bg.0 = desired_color;
                }
            } else {
                let (desired_color, desired_w) =
                    indent_rail_style(guide.owner_kind, is_active_branch);
                let desired_width = px(desired_w);
                if bg.0 != desired_color {
                    bg.0 = desired_color;
                }
                if node.width != desired_width {
                    node.width = desired_width;
                }
            }
        }
        // Patch inline-edited command summary text in-place (zero despawns/respawns while typing!).
        if let Some(doc) = project.active_doc() {
            for (summary_lbl, mut text) in &mut q_summary_labels {
                if let Some(item) = doc.commands.get(summary_lbl.command_index) {
                    let desired = truncate_display(&item.summary, 58);
                    if text.0 != desired {
                        text.0 = desired;
                    }
                }
            }
        }
        return;
    }

    let cached_blocks = ensure_cached_blocks(&project, &mut sync).to_vec();

    sync.last_cull_row_count = usize::MAX;

    // 1. Rebuild script tabs strip only when project state actually changed.
    // All open tabs are rendered inside the horizontally scrollable tab bar.
    if need_tabs_rebuild {
        commands.entity(tabs_entity).despawn_children();
        sync.pending_tab_scroll_frames = 2;

        for path in &project.open_tabs {
            let is_active = project.active_tab.as_deref() == Some(path.as_str());
            let is_dirty = project.documents.get(path).is_some_and(|d| d.dirty);
            let title = display_script_name(path);
            let bg = if is_active {
                colors::TAB_ACTIVE_BG
            } else {
                colors::TAB_INACTIVE_BG
            };
            let border = if is_active {
                colors::TAB_ACTIVE_BORDER
            } else {
                colors::PANEL_BORDER
            };
            let tab_path = path.clone();
            let close_path = path.clone();
            let show_close = project.open_tabs.len() > 1;

            let tab_entity = commands
                .spawn_scene(bsn! {
                    Node {
                        flex_shrink: 0.0,
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(5),
                        padding: UiRect::axes(px(7), px(3)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BackgroundColor({bg})
                    BorderColor::all(border)
                    ScriptTabButton { path: {tab_path} }
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_tab_press)
                    Children [
                        @{icons::icon(
                            if project.is_ui_script(path) { Icon::LayoutPanelTop } else { Icon::FileText },
                            11.5,
                            if is_active { colors::GRAPH_NODE_SELECTED_BORDER } else { colors::TEXT_MUTED },
                        )}
                        --
                        Text({title})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: size::COMPACT_FONT,
                        }
                        TextColor({if is_active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                        TextLayout { linebreak: LineBreak::NoWrap }
                    ]
                })
                .id();

            if is_dirty {
                let dot = commands
                    .spawn_scene(bsn! {
                        Node {
                            width: px(6),
                            height: px(6),
                            border_radius: BorderRadius::all(px(3)),
                        }
                        BackgroundColor({colors::DIRTY_DOT})
                        Pickable::IGNORE
                    })
                    .id();
                commands.entity(tab_entity).add_child(dot);
            }

            if show_close {
                let close_ent = commands
                    .spawn_scene(bsn! {
                        Node {
                            padding: UiRect::horizontal(px(2)),
                        }
                        CloseTabButton { path: {close_path} }
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_tab_close_press)
                        Children [
                            @{icons::icon(Icon::X, 11.0, colors::TEXT_MUTED)}
                        ]
                    })
                    .id();
                commands.entity(tab_entity).add_child(close_ent);
            }

            commands.entity(tabs_entity).add_child(tab_entity);
        }
    }

    // 2. Rebuild Command List body
    commands.entity(body_entity).despawn_children();
    let Some(doc) = project.active_doc() else {
        let empty = commands
            .spawn_scene(bsn! {
                Text("No script open. Select a node in the Story Graph or click + to create one.")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: size::COMPACT_FONT,
                }
                TextColor({colors::TEXT_MUTED})
            })
            .id();
        commands.entity(body_entity).add_child(empty);
        return;
    };

    if let Some(err) = &doc.parse_error {
        let banner = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    padding: UiRect::all(px(6)),
                    margin: UiRect::bottom(px(6)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({Color::srgba(0.45, 0.12, 0.12, 0.5)})
                BorderColor::all(colors::ERROR_RED)
                Children [
                    Text({format!("Parse error: {err}")})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(11.5),
                    }
                    TextColor({colors::ERROR_RED})
                ]
            })
            .id();
        commands.entity(body_entity).add_child(banner);
    }

    {
            let filter = project.search_query.trim();
            if !filter.is_empty() {
                // Global cross-script search results.
                let hits = project.search_project(filter, 24);
                let header = commands
                    .spawn_scene(bsn! {
                        Text({format!("Search Results ({})", hits.len())})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: FontSize::Px(11.0),
                        }
                        TextColor({colors::TEXT_MUTED})
                    })
                    .id();
                commands.entity(body_entity).add_child(header);
                for hit in hits {
                    let loc = match hit.line {
                        Some(l) => format!("{}:{l}", display_script_name(&hit.path)),
                        None => display_script_name(&hit.path),
                    };
                    let preview = truncate_display(&hit.preview, 44);
                    let row = commands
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
                            BorderColor::all(colors::PANEL_BORDER)
                            SearchResultRow {
                                path: {hit.path},
                                command_index: {hit.command_index},
                                line: {hit.line},
                            }
                            EntityCursor::System(SystemCursorIcon::Pointer)
                            on(on_search_hit_press)
                            Children [
                                Text({preview})
                                TextFont {
                                    font: FontSourceTemplate::Handle(fonts::MONO),
                                    font_size: FontSize::Px(11.5),
                                }
                                TextColor({colors::TEXT_PRIMARY})
                                --
                                Text({loc})
                                TextFont {
                                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                                    font_size: FontSize::Px(10.0),
                                }
                                TextColor({colors::TEXT_MUTED})
                            ]
                        })
                        .id();
                    commands.entity(body_entity).add_child(row);
                }
                return;
            }

            // Reuse cached deferred task bindings (`let t = ...` <-> `t.await()`) and build
            // visible row list (collapsible `Imports & Cast` drawer + neutral CFG block dividers
            // + auto-folded adjacent awaits).
            let task_analysis = &doc.task_analysis;
            let max_task_lanes = (0..doc.commands.len())
                .map(|i| task_analysis.gutter_spans_at(i).len())
                .max()
                .unwrap_or(0)
                .min(3);
            let doc_task_gutter_px = if max_task_lanes == 0 {
                0.0
            } else {
                (max_task_lanes as f32) * 4.0 + 4.0
            };
            let visible_rows = build_visible_rows(
                &doc.commands,
                task_analysis,
                &cached_blocks,
                sync.declarations_expanded,
                &sync.collapsed_blocks,
                project.selected_command,
            );

            // Track enclosing block kind per indent level so Parallel (double cyan rail) and
            // Sequence (purple rail) blocks have immediately distinguishable visual containers.
            let mut indent_kinds_by_cmd: Vec<Vec<CommandKind>> =
                vec![Vec::new(); doc.commands.len()];
            let mut active_block_stack: Vec<(usize, CommandKind)> = Vec::new();
            for (idx, item) in doc.commands.iter().enumerate() {
                while active_block_stack
                    .last()
                    .is_some_and(|(lvl, _)| *lvl >= item.indent)
                {
                    active_block_stack.pop();
                }
                let mut kinds = Vec::with_capacity(item.indent);
                for level in 1..=item.indent {
                    let owner = active_block_stack
                        .iter()
                        .rev()
                        .find(|(lvl, _)| *lvl == level - 1)
                        .map(|(_, k)| *k)
                        .unwrap_or(CommandKind::ControlFlow);
                    kinds.push(owner);
                }
                indent_kinds_by_cmd[idx] = kinds;
                if matches!(
                    item.kind,
                    CommandKind::Parallel
                        | CommandKind::Sequence
                        | CommandKind::ControlFlow
                        | CommandKind::Choice
                        | CommandKind::ChoiceOption
                        | CommandKind::Declaration
                ) || matches!(item.fields, CommandFields::ScopedBlock { .. })
                {
                    active_block_stack.push((item.indent, item.kind));
                }
            }

            // Compute the range of indented child rows owned by the currently selected parent block
            // so their vertical indent guides highlight bright blue.
            let selected_child_indent: Option<(usize, usize, usize)> =
                project.selected_command.and_then(|sel_id| {
                    let parent_pos = doc.commands.iter().position(|c| c.id == sel_id)?;
                    let parent_indent = doc.commands[parent_pos].indent;
                    let mut end_pos = parent_pos + 1;
                    while end_pos < doc.commands.len()
                        && doc.commands[end_pos].indent > parent_indent
                    {
                        end_pos += 1;
                    }
                    (end_pos > parent_pos + 1).then_some((parent_pos + 1, end_pos, parent_indent + 1))
                });

            let total = visible_rows.len();
            let first_visible = first_visible.min(total);
            let last_visible = last_visible.min(total);

            // Spawn clean top-level cards (depth 0 only) plus subtle horizontal branch hairlines
            // above `else if` / `else` rows. Nested scopes use continuous vertical block rails
            // instead of stacked 4-sided boxes so narrow sidebars stay crisp and legible.
            let group_layout = build_command_group_layout(
                &doc.commands,
                &visible_rows,
                &cached_blocks,
                &sync.collapsed_blocks,
                project.selected_command,
            );
            if first_visible < last_visible {
                for frame in &group_layout.top_frames {
                    if frame.end_row < first_visible || frame.start_row >= last_visible {
                        continue;
                    }
                    let is_selected_block = frame.block_id.as_deref().is_some_and(|id| {
                        project.selected_graph_node.as_deref() == Some(id)
                    });
                    let draw_start = frame.start_row.max(first_visible.saturating_sub(1));
                    let draw_end = frame.end_row.min(last_visible.saturating_sub(1));
                    let top_y = if draw_start == frame.start_row {
                        if frame.has_header_row {
                            (draw_start as f32) * CMD_ROW_PITCH + 6.0
                        } else {
                            (draw_start as f32) * CMD_ROW_PITCH - 0.5
                        }
                    } else {
                        (draw_start as f32) * CMD_ROW_PITCH
                    };
                    let bot_y = ((draw_end + 1) as f32) * CMD_ROW_PITCH - 1.5;
                    let frame_h = (bot_y - top_y).max(20.0);
                    let frame_bg = if is_selected_block {
                        Color::srgb(0.112, 0.118, 0.130)
                    } else {
                        Color::srgb(0.106, 0.111, 0.121)
                    };
                    let frame_border = if is_selected_block {
                        Color::srgba(0.80, 0.84, 0.90, 0.34)
                    } else {
                        Color::srgba(0.62, 0.66, 0.72, 0.14)
                    };
                    let frame_ent = commands
                        .spawn((
                            Node {
                                position_type: PositionType::Absolute,
                                left: px(-2),
                                right: px(-2),
                                top: px(top_y),
                                height: px(frame_h),
                                border: UiRect::all(px(1)),
                                border_radius: BorderRadius::all(px(6)),
                                ..default()
                            },
                            BackgroundColor(frame_bg),
                            BorderColor::all(frame_border),
                            Pickable::IGNORE,
                        ))
                        .id();
                    commands.entity(body_entity).add_child(frame_ent);
                }

                for sep in &group_layout.branch_separators {
                    if sep.row_pos < first_visible || sep.row_pos >= last_visible {
                        continue;
                    }
                    let sep_left = doc_task_gutter_px + (sep.indent as f32) * 16.0 + 4.0;
                    let sep_y = (sep.row_pos as f32) * CMD_ROW_PITCH - 1.0;
                    let line = commands
                        .spawn((
                            Node {
                                position_type: PositionType::Absolute,
                                left: px(sep_left),
                                right: px(4.0),
                                top: px(sep_y),
                                height: px(1),
                                ..default()
                            },
                            BackgroundColor(Color::srgba(0.64, 0.68, 0.75, 0.16)),
                            Pickable::IGNORE,
                        ))
                        .id();
                    commands.entity(body_entity).add_child(line);
                }
            }

            if first_visible > 0 {
                // Subtract one row_gap because `CommandListBody` inserts a gap after this spacer.
                let top_h = ((first_visible as f32) * CMD_ROW_PITCH - CMD_ROW_GAP).max(0.0);
                let spacer = commands
                    .spawn((
                        Node {
                            width: percent(100),
                            height: px(top_h),
                            flex_shrink: 0.0,
                            ..default()
                        },
                        Pickable::IGNORE,
                    ))
                    .id();
                commands.entity(body_entity).add_child(spacer);
            }

            for row_pos in first_visible..last_visible {
                match visible_rows[row_pos] {
                    VisibleRow::DeclarationsHeader { count, expanded } => {
                        let header = spawn_declarations_drawer_row(&mut commands, count, expanded);
                        commands.entity(body_entity).add_child(header);
                    }
                    VisibleRow::BlockHeader {
                        block_idx,
                        first_cmd_idx,
                    } => {
                        if let Some(span) = cached_blocks.get(block_idx) {
                            let is_selected_block = project.selected_graph_node.as_deref()
                                == Some(span.block_id.as_str());
                            let divider = spawn_block_divider_row(
                                &mut commands,
                                span,
                                first_cmd_idx,
                                is_selected_block,
                            );
                            commands.entity(body_entity).add_child(divider);
                        }
                    }
                    VisibleRow::Command(cmd_idx) => {
                        let item = &doc.commands[cmd_idx];
                        let selected = project.selected_command == Some(item.id);
                        let playing = playing_cmd_id == Some(item.id);
                        let highlighted_guide_level = selected_child_indent.and_then(|(s, e, lvl)| {
                            (cmd_idx >= s && cmd_idx < e).then_some(lvl)
                        });
                        let active_lanes: Vec<(usize, bool, bool)> = task_analysis
                            .gutter_spans_at(cmd_idx)
                            .into_iter()
                            .take(3)
                            .map(|(ti, is_start, is_end)| {
                                (task_analysis.tasks[ti].color_index, is_start, is_end)
                            })
                            .collect();
                        let graph_block_badge = group_layout
                            .graph_badge_for_cmd
                            .get(cmd_idx)
                            .copied()
                            .flatten()
                            .and_then(|b_idx| cached_blocks.get(b_idx))
                            .map(|span| {
                                let is_sel = project.selected_graph_node.as_deref()
                                    == Some(span.block_id.as_str());
                                (span, is_sel)
                            });
                        let fold_state = if is_structured_group_start(&doc.commands, cmd_idx) {
                            Some(
                                group_layout
                                    .collapsed_child_counts
                                    .get(cmd_idx)
                                    .copied()
                                    .flatten(),
                            )
                        } else {
                            None
                        };
                        let row = spawn_command_row(
                            &mut commands,
                            row_pos,
                            item,
                            selected,
                            playing,
                            project.show_line_numbers,
                            highlighted_guide_level,
                            &indent_kinds_by_cmd[cmd_idx],
                            &task_analysis,
                            &active_lanes,
                            doc_task_gutter_px,
                            fold_state,
                            graph_block_badge,
                        );
                        commands.entity(body_entity).add_child(row);
                    }
                }
            }

            if last_visible < total {
                let bot_h =
                    (((total - last_visible) as f32) * CMD_ROW_PITCH - CMD_ROW_GAP).max(0.0);
                let spacer = commands
                    .spawn((
                        Node {
                            width: percent(100),
                            height: px(bot_h),
                            flex_shrink: 0.0,
                            ..default()
                        },
                        Pickable::IGNORE,
                    ))
                    .id();
                commands.entity(body_entity).add_child(spacer);
            }

            // Bottom full-width `+` append bar (single-click: command picker; double-click: Dialogue).
            let add_bar = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        height: px(26),
                        margin: UiRect {
                            top: px(6),
                            bottom: px(8),
                        },
                        justify_content: JustifyContent::Center,
                        align_items: AlignItems::Center,
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BottomAppendBar
                    BackgroundColor({Color::NONE})
                    BorderColor::all(colors::PANEL_BORDER)
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_bottom_append_press)
                    on(on_bottom_append_over)
                    on(on_bottom_append_out)
                    Children [
                        @{icons::icon(Icon::Plus, 14.0, colors::TEXT_MUTED)}
                    ]
                })
                .id();
            commands.entity(body_entity).add_child(add_bar);
    }
}

fn spawn_block_divider_row(
    commands: &mut Commands,
    span: &ScriptBlockSpan,
    first_cmd_idx: usize,
    is_selected_block: bool,
) -> Entity {
    // Feather-light borderless corner caption sitting softly inside the enclosing block frame.
    let title_col = if is_selected_block {
        Color::srgba(0.82, 0.85, 0.90, 0.82)
    } else {
        Color::srgba(0.58, 0.61, 0.67, 0.56)
    };
    let title = span.title.clone();
    commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                height: px(CMD_ROW_HEIGHT),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::FlexEnd,
                padding: UiRect {
                    left: px(7),
                    right: px(6),
                    top: px(8),
                    bottom: px(2),
                },
            }
            BackgroundColor({Color::NONE})
            BlockDividerRow {
                block_id: {span.block_id.clone()},
                first_cmd_idx: {first_cmd_idx},
                start_line: {span.start_line},
                end_line: {span.end_line},
            }
            Tooltip("Focus Block in Graph")
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_block_divider_press)
            Children [
                Text({title})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(9.5),
                }
                TextColor({title_col})
                TextLayout { linebreak: LineBreak::NoWrap }
                Pickable::IGNORE
            ]
        })
        .id()
}

fn spawn_declarations_drawer_row(
    commands: &mut Commands,
    count: usize,
    expanded: bool,
) -> Entity {
    let chevron = if expanded {
        Icon::ChevronDown
    } else {
        Icon::ChevronRight
    };
    let label = format!("Imports & Cast ({count})");
    commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                height: px(CMD_ROW_HEIGHT),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(6),
                padding: UiRect::axes(px(8), px(2)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({Color::srgba(0.14, 0.16, 0.21, 0.72)})
            BorderColor::all(colors::PANEL_BORDER)
            DeclarationsDrawerToggle
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_declarations_drawer_toggle)
            Children [
                @{icons::icon(chevron, 11.5, colors::TEXT_MUTED)}
                --
                @{icons::icon(Icon::FileText, 11.5, colors::CMD_DECLARATION)}
                --
                Text({label})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(11.0),
                }
                TextColor({colors::TEXT_MUTED})
                TextLayout { linebreak: LineBreak::NoWrap }
            ]
        })
        .id()
}

#[allow(clippy::too_many_arguments)]
fn spawn_command_row(
    commands: &mut Commands,
    row_position: usize,
    item: &CommandItem,
    selected: bool,
    playing: bool,
    show_line_numbers: bool,
    highlighted_guide_level: Option<usize>,
    indent_owner_kinds: &[CommandKind],
    task_analysis: &TaskBindingAnalysis,
    active_lanes: &[(usize, bool, bool)],
    doc_task_gutter_px: f32,
    fold_state: Option<Option<usize>>,
    graph_block_badge: Option<(&ScriptBlockSpan, bool)>,
) -> Entity {
    let accent = command_accent(item.kind);
    let cmd_glyph = icons::command_icon(item.kind);
    let is_comment = item.kind == CommandKind::Comment;
    let is_invalid_await = task_analysis.invalid_order_awaits.contains(&item.id)
        || task_analysis.unresolved_awaits.contains(&item.id);
    let text_color = if is_invalid_await {
        colors::ERROR_RED
    } else if is_comment {
        colors::TEXT_COMMENT
    } else {
        colors::TEXT_PRIMARY
    };
    let bg = if selected {
        colors::ROW_SELECTED_BG
    } else if playing {
        colors::ROW_PLAYING_BG
    } else if is_invalid_await {
        Color::srgba(0.45, 0.12, 0.12, 0.25)
    } else {
        Color::NONE
    };
    let border = if playing {
        colors::ROW_PLAYING_BORDER
    } else if selected {
        colors::ROW_SELECTED_BORDER
    } else if is_invalid_await {
        colors::ERROR_RED.with_alpha(0.6)
    } else {
        Color::NONE
    };
    let gutter_extra_px = doc_task_gutter_px;
    let indent_px = (item.indent as f32) * 16.0;
    let line_str = if playing {
        format!(">{:>2}", item.line)
    } else {
        format!("{:>3}", item.line)
    };
    let summary = truncate_display(&item.summary, 58);

    let is_foldable = fold_state.is_some();
    let collapsed_count = fold_state.flatten();
    let fold_icon = if collapsed_count.is_some() {
        Icon::ChevronRight
    } else {
        Icon::ChevronDown
    };

    let row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                height: px(CMD_ROW_HEIGHT),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(5),
                padding: UiRect {
                    left: px(6.0 + gutter_extra_px + indent_px),
                    right: px(6.0),
                    top: px(2.0),
                    bottom: px(2.0),
                },
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({bg})
            BorderColor::all(border)
            CommandRowButton {
                row_position: {row_position},
                command_index: {item.id},
                selected: {selected},
                playing: {playing},
                is_invalid_await: {is_invalid_await},
            }
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_command_row_press)
            on(on_command_row_over)
            on(on_command_row_out)
            Children [
                // Line number gutter (toggleable with Cmd/Ctrl+L)
                Text({line_str})
                CommandRowLineLabel {
                    command_index: {item.id},
                    line: {item.line},
                }
                Node {
                    display: {if show_line_numbers { Display::Flex } else { Display::None }},
                    flex_shrink: 0.0,
                    min_width: px(24),
                }
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::MONO),
                    font_size: FontSize::Px(10.5),
                }
                TextColor({if playing { colors::ROW_PLAYING_BORDER } else { colors::TEXT_MUTED }})
                TextLayout { linebreak: LineBreak::NoWrap }
                --
                // Optional collapse/expand chevron for structured block openers (`if`, `while`, `choice`, etc.)
                Node {
                    display: {if is_foldable { Display::Flex } else { Display::None }},
                    width: px(14),
                    height: px(18),
                    flex_shrink: 0.0,
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    border_radius: BorderRadius::all(px(3)),
                }
                CommandBlockFoldToggle {
                    command_id: {item.id},
                }
                EntityCursor::System(SystemCursorIcon::Pointer)
                Tooltip("Toggle Collapse Block")
                on(on_command_block_fold_press)
                Children [
                    @{icons::icon(fold_icon, 11.0, colors::TEXT_MUTED)}
                ]
                --
                // Colored command type icon badge
                Node {
                    width: px(22),
                    height: px(18),
                    flex_shrink: 0.0,
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    border_radius: BorderRadius::all(px(3)),
                }
                BackgroundColor({accent.with_alpha(0.16)})
                Children [
                    @{icons::icon(cmd_glyph, 11.5, accent)}
                ]
                --
                // Command summary text
                Node {
                    flex_grow: 1.0,
                    min_width: px(0),
                    overflow: Overflow::clip(),
                }
                Children [
                    Text({summary})
                    CommandRowSummaryLabel {
                        command_index: {item.id},
                    }
                    TextFont {
                        font: {FontSourceTemplate::Handle((if is_comment { fonts::REGULAR } else { fonts::MONO }).into())},
                        font_size: FontSize::Px(12.0),
                    }
                    TextColor({text_color})
                    TextLayout { linebreak: LineBreak::NoWrap }
                ]
            ]
        })
        .id();

    // Right-side status / task link pills
    if let Some(info) = task_analysis.info_for_cmd(item.id) {
        if info.producer_cmd_idx == item.id {
            if info.is_adjacent_single_use {
                spawn_static_pill(commands, row, "Wait", colors::CMD_PARALLEL);
            } else if let Some(&consumer_cmd) = info.consumer_cmd_indices.first() {
                let color = task_color(info.color_index);
                let label = format!("\u{2197} {}", info.tag);
                spawn_task_jump_pill(
                    commands,
                    row,
                    &label,
                    color,
                    consumer_cmd,
                    "Click to jump to await",
                );
            }
        } else {
            let invalid = task_analysis.invalid_order_awaits.contains(&item.id);
            let color = if invalid {
                colors::ERROR_RED
            } else {
                task_color(info.color_index)
            };
            let label = if invalid {
                format!("! {}", info.tag)
            } else {
                format!("\u{23F3} {}", info.tag)
            };
            spawn_task_jump_pill(
                commands,
                row,
                &label,
                color,
                info.producer_cmd_idx,
                if invalid {
                    "Await appears before task start — click to jump to producer"
                } else {
                    "Click to jump to task start"
                },
            );
        }
    } else if task_analysis.unresolved_awaits.contains(&item.id) {
        spawn_static_pill(commands, row, "? missing", colors::ERROR_RED);
    } else if let CommandFields::AsyncBlock { exec_mode, .. } = &item.fields {
        match exec_mode {
            AsyncExecMode::WaitHere => spawn_static_pill(commands, row, "Wait", colors::CMD_PARALLEL),
            AsyncExecMode::Background => spawn_static_pill(commands, row, "BG", colors::TEXT_MUTED),
            AsyncExecMode::Handle => {}
        }
    }

    // Hidden child count badge when this structured block is collapsed.
    if let Some(hidden) = collapsed_count {
        let label = format!("+{hidden}");
        spawn_static_pill(commands, row, &label, colors::TEXT_MUTED);
    }

    // Subtle clickable Node Graph block badge on structured block headers (`If #1`, `Loop #2`, `Choice #1`).
    if let Some((span, is_selected_block)) = graph_block_badge {
        let title_col = if is_selected_block {
            Color::srgba(0.84, 0.88, 0.94, 0.90)
        } else {
            Color::srgba(0.60, 0.64, 0.71, 0.62)
        };
        let badge_bg = if is_selected_block {
            Color::srgba(0.80, 0.84, 0.90, 0.14)
        } else {
            Color::srgba(0.62, 0.66, 0.72, 0.07)
        };
        let title = span.title.clone();
        let badge = commands
            .spawn_scene(bsn! {
                Node {
                    height: px(16),
                    flex_shrink: 0.0,
                    padding: UiRect::horizontal(px(5)),
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    border_radius: BorderRadius::all(px(3)),
                }
                BackgroundColor({badge_bg})
                BlockDividerRow {
                    block_id: {span.block_id.clone()},
                    first_cmd_idx: {item.id},
                    start_line: {span.start_line},
                    end_line: {span.end_line},
                }
                Tooltip("Focus Block in Graph")
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_block_divider_press)
                Children [
                    Text({title})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(9.5),
                    }
                    TextColor({title_col})
                    TextLayout { linebreak: LineBreak::NoWrap }
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(row).add_child(badge);
    }

    // Task Lifecycle Gutter vertical bars on the far left of spanned rows.
    for (lane_idx, &(color_idx, is_start, is_end)) in active_lanes.iter().enumerate() {
        let lane_x = 3.0 + (lane_idx as f32) * 4.0;
        let lane_color = task_color(color_idx);
        let top_px = if is_start { 6.0 } else { -2.0 };
        let bottom_px = if is_end { 6.0 } else { -2.0 };
        let bar = commands
            .spawn_scene(bsn! {
                Node {
                    position_type: PositionType::Absolute,
                    left: px(lane_x),
                    top: px(top_px),
                    bottom: px(bottom_px),
                    width: px(2),
                    border_radius: BorderRadius::all(px(1)),
                }
                BackgroundColor({lane_color.with_alpha(0.85)})
                Pickable::IGNORE
            })
            .id();
        commands.entity(row).add_child(bar);
        if is_start || is_end {
            let dot_top = if is_start { 4.0 } else { CMD_ROW_HEIGHT - 9.0 };
            let cap = commands
                .spawn_scene(bsn! {
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(lane_x - 1.5),
                        top: px(dot_top),
                        width: px(5),
                        height: px(5),
                        border_radius: BorderRadius::all(px(3)),
                    }
                    BackgroundColor({lane_color})
                    Pickable::IGNORE
                })
                .id();
            commands.entity(row).add_child(cap);
        }
    }

    // Render continuous per-level vertical block rails (double cyan rail for `par`, purple rail
    // for `seq`, tinted rails for `if`/`while`/`choice`, bright blue when parent block is selected).
    for level in 1..=item.indent {
        let is_active_branch = highlighted_guide_level == Some(level);
        let owner_kind = indent_owner_kinds
            .get(level - 1)
            .copied()
            .unwrap_or(CommandKind::ControlFlow);
        let guide_x = gutter_extra_px + (level as f32) * 16.0 - 4.0;
        if owner_kind == CommandKind::Parallel {
            let rail_color = if is_active_branch {
                colors::CMD_PARALLEL
            } else {
                colors::CMD_PARALLEL.with_alpha(0.55)
            };
            for offset in [-1.5f32, 1.5f32] {
                let guide = commands
                    .spawn_scene(bsn! {
                        Node {
                            position_type: PositionType::Absolute,
                            left: px(guide_x + offset),
                            top: px(-1.5),
                            bottom: px(-1.5),
                            width: px(1.5),
                        }
                        BackgroundColor({rail_color})
                        CommandRowIndentGuide {
                            command_index: {item.id},
                            level: {level},
                            owner_kind: {owner_kind},
                        }
                        Pickable::IGNORE
                    })
                    .id();
                commands.entity(row).add_child(guide);
            }
        } else {
            let (guide_color, guide_width) = indent_rail_style(owner_kind, is_active_branch);
            let guide = commands
                .spawn_scene(bsn! {
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(guide_x),
                        top: px(-1.5),
                        bottom: px(-1.5),
                        width: px(guide_width),
                    }
                    BackgroundColor({guide_color})
                    CommandRowIndentGuide {
                        command_index: {item.id},
                        level: {level},
                        owner_kind: {owner_kind},
                    }
                    Pickable::IGNORE
                })
                .id();
            commands.entity(row).add_child(guide);
        }
    }

    row
}

fn spawn_static_pill(commands: &mut Commands, parent: Entity, text: &str, color: Color) {
    let label = text.to_string();
    let pill = commands
        .spawn_scene(bsn! {
            Node {
                flex_shrink: 0.0,
                padding: UiRect::axes(px(5), px(1)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(3)),
            }
            BackgroundColor({color.with_alpha(0.16)})
            BorderColor::all(color.with_alpha(0.45))
            Pickable::IGNORE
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
    commands.entity(parent).add_child(pill);
}

fn spawn_task_jump_pill(
    commands: &mut Commands,
    parent: Entity,
    text: &str,
    color: Color,
    target_cmd_id: usize,
    tip: &'static str,
) {
    let label = text.to_string();
    let pill = commands
        .spawn_scene(bsn! {
            Node {
                flex_shrink: 0.0,
                padding: UiRect::axes(px(5), px(1)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(3)),
            }
            BackgroundColor({color.with_alpha(0.20)})
            BorderColor::all(color.with_alpha(0.65))
            TaskBadgeJumpButton { target_cmd_id: {target_cmd_id} }
            Tooltip(tip)
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_task_badge_jump_press)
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
    commands.entity(parent).add_child(pill);
}

pub(super) fn truncate_display(s: &str, max_chars: usize) -> String {
    let mut iter = s.chars();
    let collected: String = iter.by_ref().take(max_chars).collect();
    if iter.next().is_some() {
        format!("{collected}...")
    } else {
        collected
    }
}
