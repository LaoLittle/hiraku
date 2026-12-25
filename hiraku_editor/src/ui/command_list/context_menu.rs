use super::*;

pub(super) fn on_command_ctx_menu_backdrop_press(mut press: On<PointerPress>) {
    press.propagate(false);
}

pub(super) fn on_command_ctx_menu_item_over(
    over: On<PointerOver>,
    mut q: Query<&mut BackgroundColor, With<CommandContextMenuItem>>,
) {
    if let Ok(mut bg) = q.get_mut(over.event_target()) {
        bg.0 = Color::srgba(0.26, 0.34, 0.48, 0.45);
    }
}

pub(super) fn on_command_ctx_menu_item_out(
    out: On<PointerOut>,
    mut q: Query<&mut BackgroundColor, With<CommandContextMenuItem>>,
) {
    if let Ok(mut bg) = q.get_mut(out.event_target()) {
        bg.0 = Color::NONE;
    }
}

pub(super) fn on_command_ctx_menu_item_press(
    mut press: On<PointerPress>,
    q_item: Query<&CommandContextMenuItem>,
    mut ctx_menu: ResMut<CommandContextMenuState>,
    mut project: ResMut<EditorProject>,
    mut preview_req: MessageWriter<PreviewLaunchRequest>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(action) = q_item.get(press.event_target()) else {
        return;
    };
    press.propagate(false);
    match action.clone() {
        CommandContextMenuItem::PlayFromHere { cmd_id } => {
            if let Some(path) = project.active_tab.clone()
                && let Some(doc) = project.documents.get(&path)
            {
                let target_line = doc.commands.get(cmd_id).map(|c| c.line);
                preview_req.write(PreviewLaunchRequest {
                    origin_project_root: project.root.clone(),
                    origin_project_epoch: project.session_id,
                    script_path: Some(path),
                    target_line,
                    preserve_pause: false,
                });
            }
            ctx_menu.open = None;
        }
        CommandContextMenuItem::OpenInsertAfter { cmd_id } => {
            if let Some(menu) = ctx_menu.open.as_mut() {
                menu.cmd_id = cmd_id;
                menu.mode = CommandMenuMode::InsertAfter;
                menu.category = None;
                menu.filter.clear();
                menu.dirty = true;
                menu.list_dirty = true;
                menu.pending_focus = true;
                menu.just_opened = true;
            }
        }
        CommandContextMenuItem::OpenInsertInside { cmd_id } => {
            if let Some(menu) = ctx_menu.open.as_mut() {
                menu.cmd_id = cmd_id;
                menu.mode = CommandMenuMode::InsertInside;
                menu.category = None;
                menu.filter.clear();
                menu.dirty = true;
                menu.list_dirty = true;
                menu.pending_focus = true;
                menu.just_opened = true;
            }
        }
        CommandContextMenuItem::AddElseBranch { cmd_id } => {
            project.selected_command = Some(cmd_id);
            project.add_else_to_selected_if();
            ctx_menu.open = None;
        }
        CommandContextMenuItem::InsertAfterPreset { cmd_id, preset } => {
            project.selected_command = Some(cmd_id);
            project.insert_command(preset);
            ctx_menu.open = None;
            ctx_menu.last_bottom_append_click = None;
        }
        CommandContextMenuItem::InsertInsidePreset { cmd_id, preset } => {
            project.selected_command = Some(cmd_id);
            project.insert_command_inside_selected_block(preset);
            ctx_menu.open = None;
            ctx_menu.last_bottom_append_click = None;
        }
        CommandContextMenuItem::AppendPreset { preset } => {
            project.append_command(preset);
            ctx_menu.open = None;
            ctx_menu.last_bottom_append_click = None;
        }
        CommandContextMenuItem::Duplicate { cmd_id } => {
            project.selected_command = Some(cmd_id);
            project.duplicate_selected_command();
            ctx_menu.open = None;
        }
        CommandContextMenuItem::MoveUp { cmd_id } => {
            project.selected_command = Some(cmd_id);
            project.move_selected_command(-1);
            ctx_menu.open = None;
        }
        CommandContextMenuItem::MoveDown { cmd_id } => {
            project.selected_command = Some(cmd_id);
            project.move_selected_command(1);
            ctx_menu.open = None;
        }
        CommandContextMenuItem::SplitDeferredAwait { cmd_id } => {
            project.selected_command = Some(cmd_id);
            project.split_selected_command_to_deferred_await();
            ctx_menu.open = None;
        }
        CommandContextMenuItem::JumpToCommand { target_cmd_id } => {
            project.select_command(Some(target_cmd_id));
            project.pending_scroll_to_command = Some(target_cmd_id);
            ctx_menu.open = None;
        }
        CommandContextMenuItem::Delete { cmd_id } => {
            project.selected_command = Some(cmd_id);
            project.delete_selected_command();
            ctx_menu.open = None;
        }
    }
    redraw.write(RequestRedraw);
}

fn spawn_cmd_ctx_row(
    commands: &mut Commands,
    parent: Entity,
    glyph: Icon,
    icon_color: Color,
    label: String,
    text_color: Color,
    action: CommandContextMenuItem,
) {
    let row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                height: px(25),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(7),
                padding: UiRect::axes(px(8), px(2)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({Color::NONE})
            action
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_command_ctx_menu_item_over)
            on(on_command_ctx_menu_item_out)
            on(on_command_ctx_menu_item_press)
            Children [
                @{icons::icon(glyph, 12.0, icon_color)}
                --
                Text({label})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(11.5),
                }
                TextColor({text_color})
                TextLayout { linebreak: LineBreak::NoWrap }
                Pickable::IGNORE
            ]
        })
        .id();
    commands.entity(parent).add_child(row);
}

fn spawn_cmd_ctx_divider(commands: &mut Commands, parent: Entity) {
    let div = commands
        .spawn((
            Node {
                width: percent(100),
                height: px(1),
                margin: UiRect::vertical(px(2)),
                ..default()
            },
            BackgroundColor(colors::PANEL_BORDER),
            Pickable::IGNORE,
        ))
        .id();
    commands.entity(parent).add_child(div);
}

pub(super) fn sync_command_context_menu_ui(
    project: Res<EditorProject>,
    mut ctx_menu: ResMut<CommandContextMenuState>,
    q_panel: Query<&ComputedNode, With<CommandListPanelRoot>>,
    mut q_overlay: Query<(Entity, &mut Node), With<CommandContextMenuOverlay>>,
    mut commands: Commands,
) {
    let Ok((overlay_ent, mut overlay_node)) = q_overlay.single_mut() else {
        return;
    };
    let Some(menu) = ctx_menu.open.as_mut() else {
        if overlay_node.display != Display::None {
            overlay_node.display = Display::None;
            commands.entity(overlay_ent).despawn_children();
        }
        return;
    };
    if !menu.dirty {
        return;
    }
    menu.dirty = false;

    let Some(doc) = project.active_doc() else {
        ctx_menu.open = None;
        overlay_node.display = Display::None;
        return;
    };
    if menu.mode != CommandMenuMode::Append && doc.commands.get(menu.cmd_id).is_none() {
        ctx_menu.open = None;
        overlay_node.display = Display::None;
        return;
    }

    commands.entity(overlay_ent).despawn_children();
    overlay_node.display = Display::Flex;

    let panel_size = q_panel
        .single()
        .map(|c| c.size() * c.inverse_scale_factor())
        .unwrap_or(Vec2::new(340.0, 680.0));
    let est_w = match menu.mode {
        CommandMenuMode::Actions => 174.0,
        CommandMenuMode::InsertAfter
        | CommandMenuMode::InsertInside
        | CommandMenuMode::Append => 304.0,
    };
    let est_h = match menu.mode {
        CommandMenuMode::Actions => 205.0,
        CommandMenuMode::InsertAfter
        | CommandMenuMode::InsertInside
        | CommandMenuMode::Append => 340.0,
    };
    let clamped_x = menu
        .anchor_local
        .x
        .clamp(6.0, (panel_size.x - est_w - 6.0).max(6.0));
    let clamped_y = menu
        .anchor_local
        .y
        .clamp(6.0, (panel_size.y - est_h - 6.0).max(6.0));
    overlay_node.left = px(clamped_x);
    overlay_node.top = px(clamped_y);

    let cmd_id = menu.cmd_id;
    match menu.mode {
        CommandMenuMode::Actions => {
            let Some(item) = doc.commands.get(cmd_id) else {
                return;
            };
            if !doc.is_ui_script && !crate::model::graph::is_library_module(&doc.source) {
                spawn_cmd_ctx_row(
                    &mut commands,
                    overlay_ent,
                    Icon::Play,
                    colors::PLAY_GREEN,
                    "Play".into(),
                    colors::TEXT_PRIMARY,
                    CommandContextMenuItem::PlayFromHere { cmd_id },
                );
            }

            spawn_cmd_ctx_row(
                &mut commands,
                overlay_ent,
                Icon::Plus,
                colors::ROW_SELECTED_BORDER,
                "Insert Command".into(),
                colors::TEXT_PRIMARY,
                CommandContextMenuItem::OpenInsertAfter { cmd_id },
            );

            let is_container = matches!(
                item.kind,
                CommandKind::ControlFlow
                    | CommandKind::Choice
                    | CommandKind::ChoiceOption
                    | CommandKind::Parallel
                    | CommandKind::Sequence
            ) || matches!(item.fields, CommandFields::ScopedBlock(_));
            if is_container {
                spawn_cmd_ctx_row(
                    &mut commands,
                    overlay_ent,
                    Icon::CornerDownRight,
                    colors::TEXT_MUTED,
                    "Insert Inside".into(),
                    colors::TEXT_PRIMARY,
                    CommandContextMenuItem::OpenInsertInside { cmd_id },
                );
            }
            if matches!(item.fields, CommandFields::If { has_else: false, .. }) {
                spawn_cmd_ctx_row(
                    &mut commands,
                    overlay_ent,
                    Icon::GitFork,
                    colors::ROW_SELECTED_BORDER,
                    "Add Else Branch".into(),
                    colors::TEXT_PRIMARY,
                    CommandContextMenuItem::AddElseBranch { cmd_id },
                );
            }

            spawn_cmd_ctx_divider(&mut commands, overlay_ent);
            spawn_cmd_ctx_row(
                &mut commands,
                overlay_ent,
                Icon::Copy,
                colors::TEXT_MUTED,
                "Duplicate".into(),
                colors::TEXT_PRIMARY,
                CommandContextMenuItem::Duplicate { cmd_id },
            );
            spawn_cmd_ctx_row(
                &mut commands,
                overlay_ent,
                Icon::ArrowUp,
                colors::TEXT_MUTED,
                "Move Up".into(),
                colors::TEXT_PRIMARY,
                CommandContextMenuItem::MoveUp { cmd_id },
            );
            spawn_cmd_ctx_row(
                &mut commands,
                overlay_ent,
                Icon::ArrowDown,
                colors::TEXT_MUTED,
                "Move Down".into(),
                colors::TEXT_PRIMARY,
                CommandContextMenuItem::MoveDown { cmd_id },
            );

            // Context-aware async task actions gated on ExecutionContract
            let can_split = crate::model::can_split_deferred(item);
            if can_split {
                spawn_cmd_ctx_row(
                    &mut commands,
                    overlay_ent,
                    Icon::Hourglass,
                    colors::CMD_AWAIT,
                    "Split to Deferred Await".into(),
                    colors::TEXT_PRIMARY,
                    CommandContextMenuItem::SplitDeferredAwait { cmd_id },
                );
            }
            if let Some(info) = doc.task_analysis.info_for_cmd(cmd_id)
                && !info.is_adjacent_single_use
            {
                if info.producer_cmd_idx == cmd_id {
                    if let Some(&cons_idx) = info.consumer_cmd_indices.first() {
                        let line = info.consumer_lines.first().copied().unwrap_or(0);
                        spawn_cmd_ctx_row(
                            &mut commands,
                            overlay_ent,
                            Icon::CornerDownRight,
                            colors::CMD_AWAIT,
                            format!("Jump to Await (L{line})"),
                            colors::TEXT_PRIMARY,
                            CommandContextMenuItem::JumpToCommand {
                                target_cmd_id: cons_idx,
                            },
                        );
                    }
                } else {
                    spawn_cmd_ctx_row(
                        &mut commands,
                        overlay_ent,
                        Icon::CornerDownRight,
                        colors::CMD_AWAIT,
                        format!("Jump to Task Start (L{})", info.producer_line),
                        colors::TEXT_PRIMARY,
                        CommandContextMenuItem::JumpToCommand {
                            target_cmd_id: info.producer_cmd_idx,
                        },
                    );
                }
            }

            spawn_cmd_ctx_divider(&mut commands, overlay_ent);
            spawn_cmd_ctx_row(
                &mut commands,
                overlay_ent,
                Icon::Trash2,
                colors::ERROR_RED,
                "Delete".into(),
                colors::ERROR_RED,
                CommandContextMenuItem::Delete { cmd_id },
            );
        }
        CommandMenuMode::InsertAfter
        | CommandMenuMode::InsertInside
        | CommandMenuMode::Append => {
            let mode_title = match menu.mode {
                CommandMenuMode::InsertInside => "Insert Inside Block",
                CommandMenuMode::InsertAfter => "Insert Command After",
                CommandMenuMode::Append => "Append Command",
                CommandMenuMode::Actions => unreachable!(),
            };
            let hdr = commands
                .spawn_scene(bsn! {
                    Node {
                        width: px(290),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::SpaceBetween,
                        padding: UiRect::horizontal(px(2)),
                    }
                    Children [
                        Text({mode_title})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: FontSize::Px(11.0),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                        --
                        Text("Filter or pick category")
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(9.5),
                        }
                        TextColor({colors::TEXT_MUTED})
                    ]
                })
                .id();
            commands.entity(overlay_ent).add_child(hdr);

            // Quick filter input
            let init_filter = menu.filter.clone();
            let filter_input = commands
                .spawn_scene(bsn! {
                    @PetalsTextInput
                    CommandPickerFilterInput
                    InheritableFont {
                        font: fonts::REGULAR,
                        font_size: FontSize::Px(11.5),
                    }
                    on(on_command_picker_filter_changed)
                })
                .insert((
                    EditableText::new(init_filter.clone()),
                    crate::ui::widgets::FieldSync {
                        last_committed: init_filter,
                        pending_seed: None,
                    },
                ))
                .id();
            let filter_bar = commands
                .spawn_scene(bsn! {
                    @PetalsTextInputContainer
                    Node {
                        width: px(290),
                        height: px(26),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(6),
                        padding: UiRect::horizontal(px(6)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(5)),
                    }
                    Children [
                        @{icons::icon(Icon::Search, 12.0, colors::TEXT_MUTED)}
                    ]
                })
                .id();
            commands.entity(filter_bar).add_child(filter_input);
            commands.entity(overlay_ent).add_child(filter_bar);

            // Category filter tabs (All + 8 categories)
            let cat_bar = commands
                .spawn_scene(bsn! {
                    Node {
                        width: px(290),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        flex_wrap: FlexWrap::Wrap,
                        column_gap: px(3),
                        row_gap: px(3),
                    }
                    CommandPickerCategoryBar
                })
                .id();
            commands.entity(overlay_ent).add_child(cat_bar);

            // Scrollable categorized preset list container (rebuilt on filter/category change)
            let scroll = commands
                .spawn_scene(bsn! {
                    Node {
                        width: px(290),
                        max_height: px(242),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        overflow: Overflow {
                            x: OverflowAxis::Clip,
                            y: OverflowAxis::Scroll,
                        },
                    }
                    CommandPickerScrollArea
                    ScrollPosition::default()
                    Pickable::default()
                    Children [
                        Node {
                            width: percent(100),
                            flex_shrink: 0.0,
                            display: Display::Flex,
                            flex_direction: FlexDirection::Column,
                            row_gap: px(3),
                        }
                        CommandPickerListContainer
                    ]
                })
                .insert(crate::ui::widgets::ScrollContainer {
                    axis: crate::ui::widgets::ScrollAxis::Vertical,
                    boundary: crate::ui::widgets::BoundaryPolicy::Contain,
                    extent: crate::ui::widgets::ScrollExtent::Computed,
                })
                .id();
            commands.entity(overlay_ent).add_child(scroll);
            menu.list_dirty = true;
        }
    }
}

pub(super) fn sync_command_context_menu_overlay_stack(
    mut ctx_menu: ResMut<CommandContextMenuState>,
    mut stack: ResMut<crate::ui::widgets::OverlayStack>,
    focus: Option<Res<InputFocus>>,
    entities: Query<()>,
    mut commands: Commands,
) {
    if ctx_menu.open.is_some() {
        let token_alive = ctx_menu
            .overlay_token
            .is_some_and(|e| entities.contains(e) && stack.entries.iter().any(|en| en.entity == e));
        if !token_alive {
            let prev = focus.and_then(|f| f.get());
            let token = commands
                .spawn_empty()
                .observe(
                    |_: On<crate::ui::widgets::OverlayDismissed>,
                     mut cm: ResMut<CommandContextMenuState>,
                     mut redraw: MessageWriter<RequestRedraw>| {
                        cm.open = None;
                        cm.overlay_token = None;
                        cm.last_bottom_append_click = None;
                        redraw.write(RequestRedraw);
                    },
                )
                .id();
            stack.push(token, prev);
            ctx_menu.overlay_token = Some(token);
        }
    } else if let Some(token) = ctx_menu.overlay_token.take() {
        commands.queue(move |world: &mut World| {
            crate::ui::widgets::dismiss_overlay(
                world,
                token,
                crate::ui::widgets::OverlayDismissReason::Programmatic,
            );
        });
    }
}

pub(super) fn dismiss_command_context_menu(
    mouse: Res<ButtonInput<MouseButton>>,
    hover_map: Res<HoverMap>,
    parents: Query<&ChildOf>,
    q_overlay: Query<Entity, With<CommandContextMenuOverlay>>,
    mut ctx_menu: ResMut<CommandContextMenuState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Some(menu) = ctx_menu.open.as_mut() else {
        return;
    };
    if menu.just_opened {
        menu.just_opened = false;
        return;
    }
    if mouse.just_pressed(MouseButton::Left) || mouse.just_pressed(MouseButton::Right) {
        let Ok(overlay_ent) = q_overlay.single() else {
            return;
        };
        let inside_menu = hover_map.values().any(|map| {
            map.keys().any(|&e| {
                e == overlay_ent || parents.iter_ancestors(e).any(|a| a == overlay_ent)
            })
        });
        if !inside_menu {
            ctx_menu.open = None;
            ctx_menu.last_bottom_append_click = None;
            redraw.write(RequestRedraw);
        }
    }
}
