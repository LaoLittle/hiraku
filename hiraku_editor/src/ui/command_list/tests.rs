    use super::*;

    #[test]
    fn normal_scripts_render_without_scroll_virtualization_churn() {
        // `b999.hks` (~196 lines) renders all rows at once so scrolling never despawns entities.
        let (first, last, bucket) = compute_virtual_window(220, 2400.0, 600.0, CMD_ROW_PITCH);
        assert_eq!((first, last, bucket), (0, 220, 0));
    }

    #[test]
    fn large_scripts_clamp_scroll_and_keep_window_non_empty() {
        let total = 4138;
        let max_scroll = compute_max_scroll_y(total, CMD_ROW_PITCH, 600.0, 56.0);
        let (first, last, _bucket) = compute_virtual_window(total, max_scroll, 600.0, CMD_ROW_PITCH);
        assert!(last == total);
        assert!(first < last, "bottom of large script must remain visible");
        assert!(last - first >= 20);
    }

    #[test]
    fn nested_if_else_while_and_choice_form_nested_groups_without_fragmented_inner_blocks() {
        let src = r#"bg("room")
"Alice": "Intro"
if action == "cg" {
    var vi = 0
    while vi < count {
        if !unlocked {
            vi = vi + 1
            continue
        }
        "Alice": "Show"
    }
} else if action == "music" {
    "Alice": "Music"
} else {
    "Alice": "Exit"
}
choice("Next") {
    option("A") {
        "Alice": "Chose A"
    }
    option("B") {
        "Alice": "Chose B"
    }
}
"Alice": "Outro"
"#;
        let (commands, parse_err) = crate::model::parse_command_list(src);
        assert!(parse_err.is_none(), "unexpected parse error: {parse_err:?}");
        let analysis = crate::model::analyze_task_bindings(&commands);
        let blocks = extract_script_block_spans(
            "scripts/test.hks",
            src,
            true,
            &std::collections::BTreeMap::new(),
        );
        // Node Graph CFG lowering still produces distinct CFG nodes for If / Loop / inner Blocks.
        assert!(
            blocks.len() >= 6,
            "expected CFG blocks for node graph, got {}",
            blocks.len()
        );

        let empty_folds = BTreeSet::new();
        let visible = build_visible_rows(&commands, &analysis, &blocks, false, &empty_folds, None);
        let counted = count_visible_rows(&commands, &analysis, &blocks, false, &empty_folds, None);
        assert_eq!(counted, visible.len());

        // No fragmented `BlockHeader` rows should be emitted for indented interior commands.
        for row in &visible {
            if let VisibleRow::BlockHeader { first_cmd_idx, .. } = *row {
                assert_eq!(
                    commands[first_cmd_idx].indent, 0,
                    "indented command `{}` must not emit a top-level BlockHeader",
                    commands[first_cmd_idx].summary
                );
            }
        }

        let layout =
            build_command_group_layout(&commands, &visible, &blocks, &empty_folds, None);

        // Locate row positions of key statements.
        let row_of = |needle: &str| -> usize {
            visible
                .iter()
                .position(|r| {
                    matches!(r, VisibleRow::Command(c) if commands[*c].summary.contains(needle))
                })
                .unwrap_or_else(|| panic!("missing row containing `{needle}`"))
        };
        let outer_if_row = row_of("When action == \"cg\"");
        let else_if_row = row_of("Else when action == \"music\"");
        let else_row = row_of("Otherwise");
        let exit_row = row_of("Exit");
        let while_row = row_of("While vi < count");
        let inner_if_row = row_of("When not unlocked");
        let choice_row = visible
            .iter()
            .position(|r| matches!(r, VisibleRow::Command(c) if commands[*c].kind == CommandKind::Choice))
            .expect("missing Choice row");

        // 1. Outer `if / else if / else` is ONE top-level card containing its entire chain + 2 branch hairlines.
        let outer_if_frame = layout
            .top_frames
            .iter()
            .find(|f| f.start_row == outer_if_row && !f.has_header_row)
            .expect("outer if top-level card");
        assert_eq!(outer_if_frame.end_row, exit_row);
        assert_eq!(
            layout.branch_separators,
            vec![
                BranchSeparatorLine {
                    row_pos: else_if_row,
                    indent: 0,
                },
                BranchSeparatorLine {
                    row_pos: else_row,
                    indent: 0,
                },
            ]
        );

        // 2. Nested `while` and inner `if` do NOT spawn nested 4-sided boxes (they use single rails + fold chevrons).
        assert!(
            !layout.top_frames.iter().any(|f| f.start_row == while_row),
            "nested while must not spawn a 4-sided nested box"
        );
        assert!(
            !layout.top_frames.iter().any(|f| f.start_row == inner_if_row),
            "nested if must not spawn a 4-sided nested box"
        );

        // 3. `choice` is a top-level card wrapping its options cleanly.
        assert!(layout
            .top_frames
            .iter()
            .any(|f| f.start_row == choice_row && !f.has_header_row));

        // 4. Outer `if` and nested `while` still carry clickable inline graph-block badges.
        let outer_if_cmd = commands
            .iter()
            .position(|c| c.summary.contains("When action == \"cg\""))
            .unwrap();
        let while_cmd = commands
            .iter()
            .position(|c| c.summary.contains("While vi < count"))
            .unwrap();
        let continue_cmd = commands
            .iter()
            .position(|c| c.summary.contains("Continue"))
            .unwrap();
        assert!(layout.graph_badge_for_cmd[outer_if_cmd].is_some());
        assert!(layout.graph_badge_for_cmd[while_cmd].is_some());

        // 5. Collapsing `while` hides its entire body and records the exact hidden count;
        //    selecting a command inside it auto-reveals its body.
        let mut collapsed = BTreeSet::new();
        collapsed.insert(commands[while_cmd].id);
        let folded_rows =
            build_visible_rows(&commands, &analysis, &blocks, false, &collapsed, None);
        let folded_count =
            count_visible_rows(&commands, &analysis, &blocks, false, &collapsed, None);
        assert_eq!(folded_count, folded_rows.len());
        assert!(folded_rows.len() < visible.len());
        assert!(!folded_rows
            .iter()
            .any(|r| matches!(r, VisibleRow::Command(c) if *c == continue_cmd)));
        let folded_layout =
            build_command_group_layout(&commands, &folded_rows, &blocks, &collapsed, None);
        assert_eq!(folded_layout.collapsed_child_counts[while_cmd], Some(4));

        // Auto-reveal when selecting `Continue` inside the collapsed `while` loop.
        let revealed_rows = build_visible_rows(
            &commands,
            &analysis,
            &blocks,
            false,
            &collapsed,
            Some(commands[continue_cmd].id),
        );
        assert_eq!(revealed_rows.len(), visible.len());
    }

    #[test]
    fn command_picker_presets_execution_contract_split_gate_and_overlay_stack_escape() {
        use crate::ui::widgets::{EditorWidgetsPlugin, OverlayStack};

        // 1. Every semantic preset produces valid parseable HKS.
        for preset in NewCommandPreset::ALL {
            let snippet = format!("{}\n", preset.snippet());
            let (cmds, err) = crate::model::parse_command_list(&snippet);
            assert!(
                err.is_none() && !cmds.is_empty(),
                "preset {:?} snippet failed to parse: {:?}\n{}",
                preset,
                err,
                snippet
            );
        }

        // 2. ExecutionContract gates Split to Deferred Await off for Unit actions and on for awaitable builders.
        let (unit_cmds, _) = crate::model::parse_command_list(
            "profile.write(\"cleared\", true)\nstorage.save(\"slot_1\")\nscene.picture(\"p1\", \"bg\").time(1s)\n",
        );
        assert!(!crate::model::can_split_deferred(&unit_cmds[0]));
        assert!(!crate::model::can_split_deferred(&unit_cmds[1]));
        assert!(crate::model::can_split_deferred(&unit_cmds[2]));

        // 3. CommandContextMenuOverlay participates in OverlayStack LIFO Escape dismissal.
        let mut app = App::new();
        app.add_plugins(EditorWidgetsPlugin)
            .init_resource::<CommandContextMenuState>()
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<ButtonInput<MouseButton>>()
            .init_resource::<HoverMap>()
            .add_message::<RequestRedraw>()
            .add_systems(
                Update,
                (dismiss_command_context_menu, sync_command_context_menu_overlay_stack)
                    .chain()
                    .before(crate::ui::multi_window::DialogOpenUpdateSet),
            );

        app.world_mut().resource_mut::<CommandContextMenuState>().open =
            Some(OpenCommandContextMenu::new(0, Vec2::ZERO, CommandMenuMode::Append));
        app.update();
        assert_eq!(app.world().resource::<OverlayStack>().entries.len(), 1);

        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::Escape);
        app.update();
        assert!(app.world().resource::<CommandContextMenuState>().open.is_none());
        assert!(app.world().resource::<OverlayStack>().entries.is_empty());
    }

    #[test]
    fn command_pulse_only_emits_redraw_when_actively_playing_and_visible() {
        let mut app = App::new();
        app.add_plugins(bevy::time::TimePlugin)
            .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
                std::time::Duration::from_millis(40),
            ))
            .insert_resource(WorkbenchWorkspaceTab::Story)
            .insert_resource(ViewportPlaybackState {
                paused: true,
                focused: false,
                hovered: false,
            })
            .add_message::<RequestRedraw>()
            .add_systems(Update, animate_playing_command_pulse);

        app.world_mut().spawn((
            Window {
                focused: true,
                ..default()
            },
            PrimaryWindow,
        ));
        let row_ent = app
            .world_mut()
            .spawn((
                CommandRowButton {
                    row_position: 0,
                    command_index: 0,
                    selected: true,
                    playing: true,
                    is_invalid_await: false,
                },
                Visibility::Inherited,
                BorderColor::all(colors::ROW_PLAYING_BORDER),
            ))
            .id();

        // 1. Paused runtime (`paused: true`) with `row.playing: true` emits ZERO RequestRedraw.
        for _ in 0..4 {
            app.world_mut().resource_mut::<Messages<RequestRedraw>>().clear();
            app.update();
            assert!(
                app.world().resource::<Messages<RequestRedraw>>().is_empty(),
                "paused Command List must not emit idle 30 Hz RequestRedraw"
            );
        }

        // 2. Unpaused runtime (`paused: false`) pulses at 30 Hz cadence.
        app.world_mut().resource_mut::<ViewportPlaybackState>().paused = false;
        app.world_mut().resource_mut::<Messages<RequestRedraw>>().clear();
        app.update();
        assert_eq!(
            app.world().resource::<Messages<RequestRedraw>>().len(),
            1,
            "active playing command row must emit RequestRedraw on 30 Hz tick"
        );

        // Sub-33ms step (`10ms`) must be throttled.
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(10),
        ));
        app.world_mut().resource_mut::<Messages<RequestRedraw>>().clear();
        app.update();
        assert!(
            app.world().resource::<Messages<RequestRedraw>>().is_empty(),
            "sub-33ms frame must not emit RequestRedraw"
        );

        // Completing the 33ms period (`+25ms = 35ms`) emits the next 30 Hz tick.
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(25),
        ));
        app.world_mut().resource_mut::<Messages<RequestRedraw>>().clear();
        app.update();
        assert_eq!(app.world().resource::<Messages<RequestRedraw>>().len(), 1);

        // 3. Switching away from Story tab stops redraws even while unpaused.
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(40),
        ));
        app.insert_resource(WorkbenchWorkspaceTab::Script);
        app.world_mut().resource_mut::<Messages<RequestRedraw>>().clear();
        app.update();
        assert!(app.world().resource::<Messages<RequestRedraw>>().is_empty());

        // 4. Returning to Story tab and pausing snaps border back to static ROW_PLAYING_BORDER with 0 redraws.
        app.insert_resource(WorkbenchWorkspaceTab::Story);
        app.world_mut().resource_mut::<ViewportPlaybackState>().paused = true;
        app.world_mut().resource_mut::<Messages<RequestRedraw>>().clear();
        app.update();
        assert!(app.world().resource::<Messages<RequestRedraw>>().is_empty());
        assert_eq!(
            *app.world().get::<BorderColor>(row_ent).unwrap(),
            BorderColor::all(colors::ROW_PLAYING_BORDER)
        );
    }

    #[test]
    fn inactive_command_list_drag_does_not_bump_drag_resource_change_tick() {
        let mut app = App::new();
        app.add_plugins(bevy::time::TimePlugin)
            .init_resource::<ButtonInput<MouseButton>>()
            .init_resource::<ButtonInput<KeyCode>>()
            .insert_resource(EditorProject::load_embedded_demo())
            .init_resource::<CommandListSyncState>()
            .init_resource::<CommandDragState>()
            .add_message::<PreviewLaunchRequest>()
            .add_message::<RequestRedraw>()
            .add_systems(Update, drag::update_command_list_drag);

        // Settle initial resource insertion tick.
        app.update();

        for step in 0..4 {
            app.update();
            assert!(
                !app.world().is_resource_changed::<CommandDragState>(),
                "inactive update_command_list_drag bumped CommandDragState change tick on idle step {step}"
            );
        }
    }
