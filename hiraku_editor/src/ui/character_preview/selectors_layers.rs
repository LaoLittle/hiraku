use super::*;

// ---------------------------------------------------------------------------
// Dynamic UI Builders (Left Roster/Poses & Right Resolved Layers)
// ---------------------------------------------------------------------------

pub(super) fn rebuild_character_selector_ui(
    commands: &mut Commands,
    body_entity: Entity,
    project: &EditorProject,
    state: &CharacterPreviewState,
    pose_groups: &[CharacterPoseGroup],
) {
    // 1. Character Roster (filtered + bounded to keep 70+ character projects responsive)
    let roster_needle = state.roster_search.trim().to_ascii_lowercase();
    let total_chars = project.assets.engine_catalog.characters.len();
    let matching_chars: Vec<&hiraku_engine::authoring::ProjectCharacterEntry> = project
        .assets
        .engine_catalog
        .characters
        .iter()
        .filter(|entry| {
            roster_needle.is_empty()
                || entry.id.to_ascii_lowercase().contains(&roster_needle)
                || entry
                    .display_name
                    .to_ascii_lowercase()
                    .contains(&roster_needle)
        })
        .collect();
    let roster_header = if matching_chars.len() == total_chars {
        format!("CHARACTER ROSTER ({total_chars})")
    } else {
        format!("CHARACTER ROSTER ({}/{total_chars})", matching_chars.len())
    };
    spawn_section_header(commands, body_entity, &roster_header);
    let saved_roster_scroll = ScrollPosition(Vec2::new(0.0, state.roster_scroll_y));
    let roster_scroll = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                max_height: px(168),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                overflow: Overflow {
                    x: OverflowAxis::Clip,
                    y: OverflowAxis::Scroll,
                },
                padding: UiRect::all(px(4)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(5)),
            }
            BackgroundColor({colors::WORKSPACE_BG})
            BorderColor::all(colors::PANEL_BORDER)
            saved_roster_scroll
        })
        .id();
    commands.entity(roster_scroll).insert(CharRosterScrollArea);
    commands.entity(body_entity).add_child(roster_scroll);

    let char_wrap = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Stretch,
                row_gap: px(2),
            }
        })
        .id();
    commands.entity(char_wrap).insert(CharRosterBody);
    commands.entity(roster_scroll).add_child(char_wrap);

    if total_chars == 0 {
        let empty = commands
            .spawn_scene(bsn! {
                Text("No .char.hson characters in project yet.")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: size::COMPACT_FONT,
                }
                TextColor({colors::TEXT_MUTED})
            })
            .id();
        commands.entity(char_wrap).add_child(empty);
    } else if matching_chars.is_empty() {
        let empty = commands
            .spawn_scene(bsn! {
                Text("No characters match filter.")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: size::COMPACT_FONT,
                }
                TextColor({colors::TEXT_MUTED})
            })
            .id();
        commands.entity(char_wrap).add_child(empty);
    } else {
        let matching_len = matching_chars.len();
        for entry in matching_chars.into_iter().take(MAX_VISIBLE_ROSTER_CHIPS) {
            let selected = state.selected_character.as_deref() == Some(entry.id.as_str());
            let label = if entry.display_name.is_empty() || entry.display_name == entry.id {
                entry.id.clone()
            } else {
                format!("{} · {}", entry.display_name, entry.id)
            };
            let actor_kind = ActorKind::from_hson_str(&entry.kind);
            let pose_count = if actor_kind == ActorKind::Layered2d {
                format!("{}", entry.poses.len())
            } else {
                format!("{} · {}", actor_kind.short_badge(), entry.poses.len())
            };
            let bg = if selected {
                colors::ROW_SELECTED_BG
            } else {
                Color::NONE
            };
            let border = if selected {
                colors::ROW_SELECTED_BORDER
            } else {
                Color::NONE
            };
            let txt_col = if selected {
                colors::TEXT_PRIMARY
            } else {
                colors::TEXT_MUTED
            };
            let mut chip = commands.spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    height: px(25),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    column_gap: px(6),
                    padding: UiRect::horizontal(px(8)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({bg})
                BorderColor::all(border)
                EntityCursor::System(SystemCursorIcon::Pointer)
                Children [
                    Node {
                        flex_grow: 1.0,
                        min_width: px(0),
                        overflow: Overflow::clip(),
                    }
                    Pickable::IGNORE
                    Children [
                        Text({label})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: size::COMPACT_FONT,
                        }
                        TextColor({txt_col})
                        Pickable::IGNORE
                    ]
                    --
                    Node {
                        flex_shrink: 0.0,
                        padding: UiRect::axes(px(5), px(1)),
                        border_radius: BorderRadius::all(px(8)),
                    }
                    BackgroundColor({if selected { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG.with_alpha(0.65) }})
                    Pickable::IGNORE
                    Children [
                        Text({pose_count})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(9.5),
                        }
                        TextColor({if selected { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                        Pickable::IGNORE
                    ]
                ]
            });
            chip.insert(SelectCharacterChip(entry.id.clone()));
            chip.observe(on_select_character_press);
            let chip_id = chip.id();
            commands.entity(char_wrap).add_child(chip_id);
        }
        if matching_len > MAX_VISIBLE_ROSTER_CHIPS {
            let extra = matching_len - MAX_VISIBLE_ROSTER_CHIPS;
            let hint = commands
                .spawn_scene(bsn! {
                    Node { width: percent(100), padding: UiRect::top(px(2)) }
                    Children [
                        Text({format!("+{extra} more — filter Char above to narrow")})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(9.5),
                        }
                        TextColor({colors::TEXT_MUTED})
                    ]
                })
                .id();
            commands.entity(char_wrap).add_child(hint);
        }
    }

    // 2. Active Pose Stack
    let stack_header = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                margin: UiRect::top(px(4)),
            }
            Children [
                Text({format!("ACTIVE POSE STACK ({})", state.selected_poses.len())})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(10.5),
                }
                TextColor({colors::TEXT_MUTED})
                --
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                }
                Children [
                    @FeathersToolButton {
                        @caption: bsn_list! {
                            @{icons::button_icon(Icon::Save, 11.0)}
                            --
                            Node { margin: UiRect::left(px(3)) }
                            @caption("Save Stack as Expr")
                        },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Save active pose stack as a reusable expression in Composer")
                    on(on_save_stack_as_expr_clicked)
                    --
                    @FeathersToolButton {
                        @caption: bsn_list! {
                            @{icons::button_icon(Icon::RotateCcw, 11.5)}
                            --
                            Node { margin: UiRect::left(px(4)) }
                            @caption("Reset")
                        },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Clear pose stack and reset to character basis")
                    on(on_reset_poses)
                ]
            ]
        })
        .id();
    commands.entity(body_entity).add_child(stack_header);

    let stack_wrap = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                min_height: px(28),
                padding: UiRect::all(px(6)),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                align_items: AlignItems::Center,
                column_gap: px(5),
                row_gap: px(5),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(5)),
            }
            BackgroundColor({colors::WORKSPACE_BG})
            BorderColor::all(colors::PANEL_BORDER)
        })
        .id();
    commands.entity(body_entity).add_child(stack_wrap);

    if state.selected_poses.is_empty() {
        let basis_note = commands
            .spawn_scene(bsn! {
                Text("Default basis — click poses below to stack .pose(...) layers")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(10.5),
                }
                TextColor({colors::TEXT_MUTED})
            })
            .id();
        commands.entity(stack_wrap).add_child(basis_note);
    } else {
        for (idx, pose) in state.selected_poses.iter().enumerate() {
            let label = format!("{}. {} ×", idx + 1, pose);
            let mut chip = commands.spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(7), px(3)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(10)),
                }
                BackgroundColor({colors::ROW_SELECTED_BG})
                BorderColor::all(colors::ROW_SELECTED_BORDER)
                EntityCursor::System(SystemCursorIcon::Pointer)
                Children [
                    Text({label})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                ]
            });
            chip.insert(RemovePoseAtIndex(idx));
            chip.observe(on_remove_pose_chip_press);
            let chip_id = chip.id();
            commands.entity(stack_wrap).add_child(chip_id);
        }
    }

    // 2b. Motions selector strip (when selected character declares motions)
    let active_motions: Vec<String> = state
        .selected_character
        .as_deref()
        .and_then(|cid| {
            project
                .assets
                .engine_catalog
                .characters
                .iter()
                .find(|c| c.id == cid)
        })
        .map(|entry| entry.motions.clone())
        .unwrap_or_default();
    if !active_motions.is_empty() {
        spawn_section_header(
            commands,
            body_entity,
            &format!("MOTIONS ({})", active_motions.len()),
        );
        let motion_wrap = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    flex_wrap: FlexWrap::Wrap,
                    column_gap: px(4),
                    row_gap: px(4),
                }
            })
            .id();
        commands.entity(body_entity).add_child(motion_wrap);

        for motion_id in active_motions.into_iter().take(32) {
            let active = state.selected_motion.as_deref() == Some(motion_id.as_str());
            let mut chip = commands.spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(7), px(3)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG }})
                BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                EntityCursor::System(SystemCursorIcon::Pointer)
                Children [
                    Text({motion_id.clone()})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                    Pickable::IGNORE
                ]
            });
            chip.insert(SelectMotionChip(motion_id));
            chip.observe(on_select_motion_press);
            let chip_id = chip.id();
            commands.entity(motion_wrap).add_child(chip_id);
        }
    }

    // 3. Pose Categories & Pose Toggle Grid
    if !pose_groups.is_empty() {
        spawn_section_header(commands, body_entity, "POSE CATEGORIES");
        let cat_wrap = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    flex_wrap: FlexWrap::Wrap,
                    column_gap: px(4),
                    row_gap: px(4),
                }
            })
            .id();
        commands.entity(body_entity).add_child(cat_wrap);

        let total_poses: usize = pose_groups.iter().map(|g| g.poses.len()).sum();
        let mut categories: Vec<(String, String)> =
            vec![("All".to_string(), format!("All ({total_poses})"))];
        for g in pose_groups {
            categories.push((
                g.category.clone(),
                format!("{} ({})", g.category, g.poses.len()),
            ));
        }

        for (cat_key, cat_label) in categories {
            let active = state.selected_pose_category == cat_key;
            let bg = if active {
                colors::TAB_ACTIVE_BG
            } else {
                colors::GRAPH_PORT_BG
            };
            let border = if active {
                colors::TAB_ACTIVE_BORDER
            } else {
                colors::PANEL_BORDER
            };
            let mut chip = commands.spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(7), px(3)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({bg})
                BorderColor::all(border)
                EntityCursor::System(SystemCursorIcon::Pointer)
                Children [
                    Text({cat_label})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                    Pickable::IGNORE
                ]
            });
            chip.insert(SelectPoseCategoryChip(cat_key));
            chip.observe(on_select_category_press);
            let chip_id = chip.id();
            commands.entity(cat_wrap).add_child(chip_id);
        }

        let pose_needle = state.pose_search.trim().to_ascii_lowercase();
        let mut shown_pose_chips = 0usize;
        let mut hidden_pose_chips = 0usize;
        let mut total_matching_poses = 0usize;

        for group in pose_groups {
            if state.selected_pose_category != "All"
                && state.selected_pose_category != group.category
            {
                continue;
            }
            let matching_poses: Vec<&String> = group
                .poses
                .iter()
                .filter(|pose_name| {
                    pose_needle.is_empty()
                        || pose_name.to_ascii_lowercase().contains(&pose_needle)
                })
                .collect();
            if matching_poses.is_empty() {
                continue;
            }
            // Keep pose buttons in strictly stable order — never re-sort on click so the
            // button grid stays rock-steady under the cursor (active stack is shown above).
            total_matching_poses += matching_poses.len();

            if shown_pose_chips >= MAX_VISIBLE_POSE_CHIPS {
                hidden_pose_chips += matching_poses.len();
                continue;
            }
            let budget = MAX_VISIBLE_POSE_CHIPS - shown_pose_chips;
            let to_show = matching_poses.len().min(budget);
            hidden_pose_chips += matching_poses.len() - to_show;

            spawn_section_header(
                commands,
                body_entity,
                &format!(
                    "{} ({})",
                    group.category.to_uppercase(),
                    matching_poses.len()
                ),
            );
            let grid = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        flex_wrap: FlexWrap::Wrap,
                        justify_content: JustifyContent::SpaceBetween,
                        row_gap: px(4),
                    }
                })
                .id();
            commands.entity(body_entity).add_child(grid);

            for pose_name in matching_poses.into_iter().take(to_show) {
                shown_pose_chips += 1;
                let stack_pos = state.selected_poses.iter().position(|p| p == pose_name);
                let active = stack_pos.is_some();
                let badge_text = stack_pos.map(|idx| format!("{}", idx + 1)).unwrap_or_default();
                let bg = if active {
                    colors::ROW_SELECTED_BG
                } else {
                    colors::PANEL_HEADER_BG
                };
                let border = if active {
                    colors::ROW_SELECTED_BORDER
                } else {
                    colors::PANEL_BORDER.with_alpha(0.75)
                };
                let mut chip = commands.spawn_scene(bsn! {
                    Node {
                        width: percent(48.8),
                        height: px(25),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::SpaceBetween,
                        column_gap: px(4),
                        padding: UiRect::horizontal(px(7)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                        overflow: Overflow::clip(),
                    }
                    BackgroundColor({bg})
                    BorderColor::all(border)
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    Children [
                        Node {
                            flex_grow: 1.0,
                            min_width: px(0),
                            overflow: Overflow::clip(),
                        }
                        Pickable::IGNORE
                        Children [
                            Text({pose_name.clone()})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::MONO),
                                font_size: FontSize::Px(10.5),
                            }
                            TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                            Pickable::IGNORE
                        ]
                        --
                        Node {
                            min_width: px(16),
                            height: px(15),
                            flex_shrink: 0.0,
                            justify_content: JustifyContent::Center,
                            align_items: AlignItems::Center,
                            border_radius: BorderRadius::all(px(7)),
                            display: {if active { Display::Flex } else { Display::None }},
                        }
                        BackgroundColor({colors::TAB_ACTIVE_BG})
                        Pickable::IGNORE
                        Children [
                            Text({badge_text})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::MONO),
                                font_size: FontSize::Px(9.0),
                            }
                            TextColor({colors::TEXT_PRIMARY})
                            Pickable::IGNORE
                        ]
                    ]
                });
                chip.insert(TogglePoseChip(pose_name.clone()));
                chip.observe(on_toggle_pose_press);
                let chip_id = chip.id();
                commands.entity(grid).add_child(chip_id);
            }
        }

        if total_matching_poses == 0 && !pose_needle.is_empty() {
            let empty = commands
                .spawn_scene(bsn! {
                    Text("No poses match filter.")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: size::COMPACT_FONT,
                    }
                    TextColor({colors::TEXT_MUTED})
                })
                .id();
            commands.entity(body_entity).add_child(empty);
        } else if hidden_pose_chips > 0 {
            let hint = commands
                .spawn_scene(bsn! {
                    Text({format!("+{hidden_pose_chips} more poses — filter Pose above or pick a category")})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                })
                .id();
            commands.entity(body_entity).add_child(hint);
        }
    }
}

pub(super) fn rebuild_resolved_layers_ui(
    commands: &mut Commands,
    layers_entity: Entity,
    layers: &[CharacterPreviewLayer],
) {
    if layers.is_empty() {
        let empty = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    padding: UiRect::all(px(12)),
                }
                Children [
                    Text("No active layers resolved.")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: size::COMPACT_FONT,
                    }
                    TextColor({colors::TEXT_MUTED})
                ]
            })
            .id();
        commands.entity(layers_entity).add_child(empty);
        return;
    }

    // Show top-most drawn layers first (front-to-back) just like Photoshop/Blender layer stacks,
    // displaying exact runtime `layer` number, `slot`, `offset`, `texture_id`, and blend/mask info.
    for layer in layers.iter().rev() {
        let slot_str = layer.slot_name.as_deref().unwrap_or("unslotted");
        let mut flags = Vec::new();
        if layer.blend == PreviewBlendMode::Multiply {
            flags.push("MUL".to_string());
        }
        if let Some(m) = layer.mask {
            let k = match m.kind {
                PreviewMaskKind::Write => "MASK:W",
                PreviewMaskKind::Read => "MASK:R",
            };
            flags.push(format!("{k}#{}", m.reference));
        }
        if layer.color[3] < 255 {
            flags.push(format!("a={}", layer.color[3]));
        }
        let header_right = if flags.is_empty() {
            format!("z={:.0}", layer.layer)
        } else {
            format!("{} · z={:.0}", flags.join(" "), layer.layer)
        };
        let detail = format!(
            "slot: {} · offset: ({:.1}, {:.1})",
            slot_str, layer.offset[0], layer.offset[1]
        );
        let tex_line = format!("tex: {}", layer.texture_id);

        let card = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    padding: UiRect::axes(px(8), px(5)),
                    row_gap: px(2),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({colors::GRAPH_PORT_BG.with_alpha(0.65)})
                BorderColor::all(colors::PANEL_BORDER.with_alpha(0.75))
                Children [
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::SpaceBetween,
                        column_gap: px(6),
                    }
                    Children [
                        Text({layer.part_id.clone()})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(11.0),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                        --
                        Text({header_right})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(9.5),
                        }
                        TextColor({colors::CALL_CYAN})
                    ]
                    --
                    Text({detail})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(9.5),
                    }
                    TextColor({colors::TEXT_MUTED})
                    --
                    Text({tex_line})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(9.5),
                    }
                    TextColor({colors::TEXT_COMMENT})
                ]
            })
            .id();
        commands.entity(layers_entity).add_child(card);
    }
}

fn spawn_section_header(commands: &mut Commands, parent: Entity, title: &str) {
    let hdr = commands
        .spawn_scene(bsn! {
            Text({title.to_string()})
            TextFont {
                font: FontSourceTemplate::Handle(fonts::BOLD),
                font_size: FontSize::Px(10.5),
            }
            TextColor({colors::TEXT_MUTED})
        })
        .id();
    commands.entity(parent).add_child(hdr);
}

fn spawn_actor_summary_card(
    commands: &mut Commands,
    parent: Entity,
    title: impl Into<String>,
    badge: impl Into<String>,
    lines: &[String],
) {
    let title = title.into();
    let badge = badge.into();
    let card = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                padding: UiRect::axes(px(8), px(6)),
                row_gap: px(3),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({colors::GRAPH_PORT_BG.with_alpha(0.65)})
            BorderColor::all(colors::PANEL_BORDER.with_alpha(0.75))
            Children [
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    column_gap: px(6),
                }
                Children [
                    Text({title})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    --
                    Text({badge})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(9.5),
                    }
                    TextColor({colors::CALL_CYAN})
                ]
            ]
        })
        .id();
    for line in lines {
        let row = commands
            .spawn_scene(bsn! {
                Text({line.clone()})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::MONO),
                    font_size: FontSize::Px(9.5),
                }
                TextColor({colors::TEXT_MUTED})
            })
            .id();
        commands.entity(card).add_child(row);
    }
    commands.entity(parent).add_child(card);
}

pub(super) fn resolve_active_video_clip_for_preview(
    doc: &CharacterDocument,
    selected_motion: Option<&str>,
    selected_poses: &[String],
) -> Option<String> {
    if let Some(m_id) = selected_motion
        && let Some(m) = doc.motions.get(m_id)
        && !m.clip.trim().is_empty()
    {
        return Some(m.clip.clone());
    }
    for pose in selected_poses.iter().rev() {
        if let Some(vp) = doc.video.poses.get(pose) {
            if let Some(ref clip) = vp.clip
                && !clip.trim().is_empty()
            {
                return Some(clip.clone());
            }
            if let Some(ref m_id) = vp.motion
                && let Some(m) = doc.motions.get(m_id)
                && !m.clip.trim().is_empty()
            {
                return Some(m.clip.clone());
            }
        }
    }
    if let Some(ref def_m) = doc.default_motion
        && let Some(m) = doc.motions.get(def_m)
        && !m.clip.trim().is_empty()
    {
        return Some(m.clip.clone());
    }
    doc.motions
        .values()
        .find(|m| !m.clip.trim().is_empty())
        .map(|m| m.clip.clone())
}

pub(super) fn rebuild_video_actor_summary_ui(
    commands: &mut Commands,
    parent: Entity,
    doc: &CharacterDocument,
    selected_motion: Option<&str>,
    selected_poses: &[String],
    video_info: Option<&hiraku_video::VideoStreamInfo>,
) {
    let active_clip = resolve_active_video_clip_for_preview(doc, selected_motion, selected_poses);
    let mut stream_lines = vec![format!(
        "clip: {}",
        active_clip.as_deref().unwrap_or("(none)")
    )];
    if let Some(info) = video_info {
        stream_lines.push(format!(
            "stream: {}×{} · {} ({})",
            info.width, info.height, info.video_codec, info.container
        ));
        if let Some(ref audio) = info.audio_codec {
            stream_lines.push(format!("audio: {audio} ({}Hz)", info.sample_rate));
        }
    } else if active_clip.is_some() {
        stream_lines.push("stream: clip file not found on disk yet".to_string());
    }
    if let Some(ms) = doc.default_fade_ms {
        stream_lines.push(format!("default_fade_ms: {ms}ms"));
    }
    spawn_actor_summary_card(commands, parent, "Video Actor", "VID", &stream_lines);

    if !doc.motions.is_empty() {
        let lines: Vec<String> = doc
            .motions
            .iter()
            .map(|(id, m)| {
                let star = if doc.default_motion.as_deref() == Some(id.as_str()) {
                    "★ "
                } else {
                    ""
                };
                format!("{star}{id}: {} ({:.2}x)", m.clip, m.speed)
            })
            .collect();
        spawn_actor_summary_card(
            commands,
            parent,
            "Motions",
            format!("{}", doc.motions.len()),
            &lines,
        );
    }

    if !doc.transitions.is_empty() {
        let lines: Vec<String> = doc
            .transitions
            .iter()
            .map(|t| format!("{} -> {} : {}", t.from, t.to, t.clip))
            .collect();
        spawn_actor_summary_card(
            commands,
            parent,
            "Transitions",
            format!("{}", doc.transitions.len()),
            &lines,
        );
    }
}

pub(super) fn rebuild_gltf_actor_summary_ui(
    commands: &mut Commands,
    parent: Entity,
    doc: &CharacterDocument,
    selected_poses: &[String],
    selected_motion: Option<&str>,
    summary: Option<&hiraku_engine::authoring::GltfAssetSummary>,
) {
    let cam = &doc.gltf.camera;
    let mut model_lines = vec![
        format!(
            "model: {}",
            if doc.gltf.model.is_empty() {
                "(none)"
            } else {
                &doc.gltf.model
            }
        ),
        format!(
            "camera: dist={:.2} fov={:.0}° res={}×{}",
            cam.distance, cam.fov_deg, cam.resolution[0], cam.resolution[1]
        ),
        format!(
            "look_at: [{:.2}, {:.2}, {:.2}] · light={:.2}",
            cam.look_at[0], cam.look_at[1], cam.look_at[2], cam.light_intensity
        ),
    ];
    if let Some(sum) = summary {
        model_lines.push(format!(
            "asset: {} clips · {} morphs · {} nodes",
            sum.animation_clips.len(),
            sum.morph_target_names.len(),
            sum.mesh_nodes.len()
        ));
    }
    spawn_actor_summary_card(commands, parent, "3D glTF Actor", "3D", &model_lines);

    // Active pose morphs & node visibility overrides
    let mut active_morphs: Vec<String> = Vec::new();
    let mut active_nodes: Vec<String> = Vec::new();
    for pose_name in doc.basis.iter().chain(selected_poses.iter()) {
        if let Some(pose) = doc.gltf.poses.get(pose_name) {
            for (k, v) in &pose.morphs {
                active_morphs.push(format!("{k} = {v:.2} ({pose_name})"));
            }
            for n in &pose.hide_nodes {
                active_nodes.push(format!("hide: {n} ({pose_name})"));
            }
            for n in &pose.show_nodes {
                active_nodes.push(format!("show: {n} ({pose_name})"));
            }
        }
    }
    if !active_morphs.is_empty() || !active_nodes.is_empty() {
        let mut lines = active_morphs;
        lines.extend(active_nodes);
        lines.truncate(24);
        spawn_actor_summary_card(
            commands,
            parent,
            "Active Pose Overrides",
            format!("{}", lines.len()),
            &lines,
        );
    }

    if !doc.motions.is_empty() {
        let lines: Vec<String> = doc
            .motions
            .iter()
            .map(|(id, m)| {
                let mark = if selected_motion == Some(id.as_str()) {
                    "▶ "
                } else if doc.default_motion.as_deref() == Some(id.as_str()) {
                    "★ "
                } else {
                    ""
                };
                format!("{mark}{id} -> clip `{}` ({:.2}x)", m.clip, m.speed)
            })
            .collect();
        spawn_actor_summary_card(
            commands,
            parent,
            "Animation Motions",
            format!("{}", doc.motions.len()),
            &lines,
        );
    }
}
