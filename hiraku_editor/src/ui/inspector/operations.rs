use super::apply::{on_action_arg_source_mode_press, on_field_text_changed};
use super::panel::{on_jump_to_command_press, on_jump_to_script_line_press};
use super::pickers::on_dropdown_trigger_press;
use super::schema::{
    spawn_bool_field, spawn_dropdown_trigger_row, spawn_inline_note, spawn_mode_chips,
    spawn_multiline_readonly_notice, spawn_text_field,
};
use super::state::{
    ActionArgFieldBinding, ActionArgPresetChip, ActionArgSourceModeBtn, ActionCalleePresetChip,
    AddActionArgBtn, AddInsideBlockBtn, DropdownTarget, DropdownTrigger, FieldBinding,
    InitialFieldValue, InputPatchField, InputPatchPresetBtn, InputPatchTarget, InputPatchToggleBtn,
    InspectorState, JumpToCommandBtn, JumpToScriptLineBtn, PRINTER_SPEED_PRESETS,
    RemoveActionArgBtn, ScopedArgFieldBinding, ScopedArgPresetChip, SplitDeferredAwaitBtn,
    UI_ROLE_PRESETS,
};
use crate::icons;
use crate::icons::Icon;
use crate::layout::Tooltip;
use crate::model::{
    AsyncExecMode, CommandFields, EditorProject, InputPatchModel, InputPermissionsModel,
    NewCommandPreset, ValueSourceMode, classify_value_expr, collect_project_functions,
    format_input_patch_expr, parse_input_patch_expr,
};
use crate::theme::{colors, command_accent};
use crate::ui::autocomplete::AutocompleteContext;
use bevy::feathers::constants::{fonts, size};
use bevy::feathers::controls::{FeathersTextInput, FeathersTextInputContainer};
use bevy::feathers::font_styles::InheritableFont;
use bevy::picking::cursor::EntityCursor;
use bevy::prelude::*;
use bevy::text::FontSourceTemplate;
use bevy::window::SystemCursorIcon;

pub(super) fn default_action_arg_expr(type_hint: &str) -> String {
    match type_hint {
        "Bool" => "false".to_string(),
        "Int" => "0".to_string(),
        "Float" => "1.0".to_string(),
        "Duration" => "0.5s".to_string(),
        "String" => "\"\"".to_string(),
        "Module" => "@startup".to_string(),
        _ => "\"\"".to_string(),
    }
}

pub(super) fn on_split_deferred_await_press(
    mut press: On<PointerPress>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    project.split_selected_command_to_deferred_await();
    press.propagate(false);
}

fn on_add_action_arg_press(
    mut press: On<PointerPress>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Some(CommandFields::ActionCall { args, .. }) = state.draft.as_mut() {
        args.push("\"\"".to_string());
        if let Some(updated) = state.draft.clone() {
            project.apply_inspector_edit_and_save(updated);
        }
    }
    press.propagate(false);
}

fn on_remove_action_arg_press(
    mut press: On<PointerPress>,
    q_btns: Query<&RemoveActionArgBtn>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(btn) = q_btns.get(press.event_target()) else {
        return;
    };
    if let Some(CommandFields::ActionCall { args, .. }) = state.draft.as_mut()
        && btn.0 < args.len()
    {
        args.remove(btn.0);
        if let Some(updated) = state.draft.clone() {
            project.apply_inspector_edit_and_save(updated);
        }
    }
    press.propagate(false);
}

pub(super) fn spawn_async_block_inspector(
    commands: &mut Commands,
    parent: Entity,
    project: &EditorProject,
    cmd_id: usize,
    is_parallel: bool,
    mode: AsyncExecMode,
    handle_name: &str,
) {
    // 1. Block kind switcher: Parallel (par) vs Sequence (seq)
    let kind_choices: &[(&str, &str)] = &[("par", "Parallel (par)"), ("seq", "Sequence (seq)")];
    let current_kind = if is_parallel { "par" } else { "seq" };
    spawn_mode_chips(
        commands,
        parent,
        "Group Type",
        kind_choices,
        current_kind,
    );

    // 2. Execution / Await timing mode
    let mode_choices: &[(&str, &str)] = &[
        ("wait", "Wait Here"),
        ("bg", "Background"),
        ("handle", "Wait Later"),
    ];
    let current_mode = match mode {
        AsyncExecMode::WaitHere => "wait",
        AsyncExecMode::Background => "bg",
        AsyncExecMode::Handle => "handle",
    };
    spawn_mode_chips(
        commands,
        parent,
        "Timing",
        mode_choices,
        current_mode,
    );

    if mode == AsyncExecMode::Handle {
        spawn_text_field(
            commands,
            parent,
            "Task Handle",
            FieldBinding::TextA,
            handle_name,
        );
        // Show paired await jump button if found
        if let Some(doc) = project.active_doc() {
            let analysis = &doc.task_analysis;
            if let Some(info) = analysis.info_for_cmd(cmd_id)
                && let Some(&consumer_cmd) = info.consumer_cmd_indices.first()
            {
                let consumer_line = info.consumer_lines.first().copied().unwrap_or(0);
                let btn = commands
                    .spawn_scene(bsn! {
                        Node {
                            width: percent(100),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            justify_content: JustifyContent::Center,
                            column_gap: px(6),
                            padding: UiRect::axes(px(8), px(5)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(4)),
                        }
                        BackgroundColor({colors::GRAPH_PORT_BG})
                        BorderColor::all(colors::CMD_AWAIT.with_alpha(0.6))
                        JumpToCommandBtn { cmd_id: {consumer_cmd} }
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_jump_to_command_press)
                        Children [
                            @{icons::icon(Icon::CornerDownRight, 12.0, colors::CMD_AWAIT)}
                            --
                            Text({format!("Jump to Await ({} · L{})", info.tag, consumer_line)})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::REGULAR),
                                font_size: FontSize::Px(11.0),
                            }
                            TextColor({colors::TEXT_PRIMARY})
                            Pickable::IGNORE
                        ]
                    })
                    .id();
                commands.entity(parent).add_child(btn);
            }
        }
    } else {
        // One-click Split Deferred Await button
        let split_btn = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::Center,
                    column_gap: px(6),
                    padding: UiRect::axes(px(8), px(5)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({colors::GRAPH_PORT_BG})
                BorderColor::all(colors::PANEL_BORDER)
                SplitDeferredAwaitBtn
                Tooltip("Split to Deferred Await")
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_split_deferred_await_press)
                Children [
                    @{icons::icon(Icon::Hourglass, 12.0, colors::CMD_AWAIT)}
                    --
                    Text("Split Deferred Await (Wait Later)")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(parent).add_child(split_btn);
    }

    // Expanded quick add-inside-block buttons (staging, pictures, audio, wait, nested par/seq, action)
    spawn_add_inside_block_buttons(commands, parent, "Add Inside Group");
}

fn spawn_add_inside_block_buttons(commands: &mut Commands, parent: Entity, title: &str) {
    let section = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                row_gap: px(5),
                padding: UiRect::all(px(6)),
                margin: UiRect::top(px(2)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({colors::GRAPH_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                Text({title.to_string()})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(10.0),
                }
                TextColor({colors::TEXT_MUTED})
            ]
        })
        .id();

    let grid = commands
        .spawn(Node {
            width: percent(100),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::Wrap,
            column_gap: px(4),
            row_gap: px(4),
            ..default()
        })
        .id();

    let presets: &[(Icon, &str, NewCommandPreset)] = &[
        (Icon::Image, "BG", NewCommandPreset::Background),
        (Icon::User, "Char", NewCommandPreset::Character),
        (Icon::Layers, "Picture", NewCommandPreset::Picture),
        (Icon::Square, "Curtain", NewCommandPreset::Curtain),
        (Icon::Crosshair, "Camera", NewCommandPreset::Camera),
        (Icon::Music, "BGM", NewCommandPreset::Audio),
        (Icon::Music, "SFX", NewCommandPreset::Sfx),
        (Icon::Music, "Voice", NewCommandPreset::Voice),
        (Icon::Clock, "Wait", NewCommandPreset::Wait),
        (Icon::Layers, "Par", NewCommandPreset::Parallel),
        (Icon::List, "Seq", NewCommandPreset::Sequence),
        (Icon::Sparkles, "Action", NewCommandPreset::ActionCall),
    ];
    for &(glyph, lbl, preset) in presets {
        let accent = command_accent(preset.command_kind());
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                    padding: UiRect::axes(px(6), px(3)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({colors::GRAPH_PORT_BG})
                BorderColor::all(colors::PANEL_BORDER)
                AddInsideBlockBtn(preset)
                Tooltip({preset.label()})
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_add_inside_block_press)
                Children [
                    @{icons::icon(glyph, 11.0, accent)}
                    --
                    Text({lbl})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(grid).add_child(chip);
    }
    commands.entity(section).add_child(grid);
    commands.entity(parent).add_child(section);
}

fn on_add_inside_block_press(
    mut press: On<PointerPress>,
    q_btns: Query<&AddInsideBlockBtn>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(btn) = q_btns.get(press.event_target()) {
        project.insert_command_inside_selected_block(btn.0);
        press.propagate(false);
    }
}

pub(super) fn spawn_await_task_inspector(
    commands: &mut Commands,
    parent: Entity,
    project: &EditorProject,
    cmd_id: usize,
    handle: &str,
    is_cancel: bool,
) {
    let mode_choices: &[(&str, &str)] = &[("await", "Await Completion"), ("cancel", "Cancel Task")];
    spawn_mode_chips(
        commands,
        parent,
        "Action",
        mode_choices,
        if is_cancel { "cancel" } else { "await" },
    );

    spawn_dropdown_trigger_row(
        commands,
        parent,
        "Target Task",
        handle,
        "Select started task...",
        DropdownTarget::AwaitTaskTarget,
    );
    spawn_text_field(commands, parent, "Handle Name", FieldBinding::TextA, handle);

    if let Some(doc) = project.active_doc() {
        let analysis = &doc.task_analysis;
        if analysis.unresolved_awaits.contains(&cmd_id) {
            spawn_multiline_readonly_notice(
                commands,
                parent,
                "No task producer found for this handle in the current script.",
            );
        } else if let Some(info) = analysis.info_for_cmd(cmd_id) {
            if analysis.invalid_order_awaits.contains(&cmd_id) {
                spawn_multiline_readonly_notice(
                    commands,
                    parent,
                    "Warning: this await appears BEFORE its task starts! Drag it below the producer.",
                );
            }
            let btn = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::Center,
                        column_gap: px(6),
                        padding: UiRect::axes(px(8), px(5)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BackgroundColor({colors::GRAPH_PORT_BG})
                    BorderColor::all(colors::CMD_AWAIT.with_alpha(0.6))
                    JumpToCommandBtn { cmd_id: {info.producer_cmd_idx} }
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_jump_to_command_press)
                    Children [
                        @{icons::icon(Icon::ArrowUp, 12.0, colors::CMD_AWAIT)}
                        --
                        Text({format!("Jump to Task Start ({} · L{})", info.tag, info.producer_line)})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(11.0),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(parent).add_child(btn);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_action_call_inspector(
    commands: &mut Commands,
    parent: Entity,
    project: &EditorProject,
    _cmd_id: usize,
    callee: &str,
    args: &[String],
    awaited: bool,
    handle_name: &str,
) {
    let catalog = collect_project_functions(project, project.active_tab.as_deref());
    let matched_sig = catalog.iter().find(|s| s.call_name == callee.trim());

    spawn_dropdown_trigger_row(
        commands,
        parent,
        "Function",
        callee,
        "Pick function...",
        DropdownTarget::ActionCallee,
    );
    spawn_text_field(commands, parent, "Callee", FieldBinding::TextA, callee);

    // Quick-switch chips for printer.*, storage.*, profile.*, and story.* actions
    if callee.trim().starts_with("printer.") {
        spawn_action_callee_chips(
            commands,
            parent,
            "Printer",
            &[
                ("printer.hide", "Hide"),
                ("printer.show", "Show"),
                ("printer.clear", "Clear"),
                ("printer.keep", "Keep"),
                ("printer.speed", "Speed"),
                ("printer.waitForReveal", "Wait Reveal"),
            ],
            callee.trim(),
        );
    } else if callee.trim().starts_with("storage.") {
        spawn_action_callee_chips(
            commands,
            parent,
            "Storage",
            &[
                ("storage.save", "Save"),
                ("storage.load", "Load"),
                ("storage.delete", "Delete"),
                ("storage.setSuspendSlot", "Suspend Slot"),
            ],
            callee.trim(),
        );
    } else if callee.trim().starts_with("profile.") {
        spawn_action_callee_chips(
            commands,
            parent,
            "Profile",
            &[("profile.write", "Write"), ("profile.read", "Read")],
            callee.trim(),
        );
    } else if callee.trim().starts_with("story.") {
        spawn_action_callee_chips(
            commands,
            parent,
            "Story",
            &[
                ("story.sceneTitles", "Titles"),
                ("story.input", "Input"),
                ("story.markScene", "Mark Scene"),
                ("story.markOrigin", "Mark Origin"),
            ],
            callee.trim(),
        );
    }

    if let Some(sig) = matched_sig
        && let (Some(src_path), Some(src_line)) = (&sig.source_path, sig.line)
    {
        let target_path = src_path.clone();
        let jump_btn = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::Center,
                    column_gap: px(6),
                    padding: UiRect::axes(px(8), px(4)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({colors::GRAPH_PORT_BG})
                BorderColor::all(colors::PANEL_BORDER)
                JumpToScriptLineBtn { path: {target_path}, line: {src_line} }
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_jump_to_script_line_press)
                Children [
                    @{icons::icon(Icon::ExternalLink, 11.5, colors::CMD_ACTION)}
                    --
                    Text({format!("Go to Definition ({src_path}:{src_line})")})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(parent).add_child(jump_btn);
    }

    // Arguments with parameter names + Value Source Mode (`Val` | `Var` | `Fn` | `fx`)
    for (idx, arg_val) in args.iter().enumerate() {
        let param_label = matched_sig
            .and_then(|s| s.params.get(idx))
            .map(|p| {
                if p.type_name.is_empty() || p.type_name == "Any" {
                    p.name.clone()
                } else {
                    format!("{} ({})", p.name, p.type_name)
                }
            })
            .unwrap_or_else(|| format!("Arg {}", idx + 1));

        let mode = classify_value_expr(arg_val);
        let arg_block = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    row_gap: px(3),
                    padding: UiRect::all(px(5)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({colors::GRAPH_PORT_BG.with_alpha(0.55)})
                BorderColor::all(colors::PANEL_BORDER.with_alpha(0.7))
            })
            .id();

        let header = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    column_gap: px(4),
                }
                Children [
                    Text({param_label})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                ]
            })
            .id();

        let mode_bar = commands
            .spawn_scene(bsn! {
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(2),
                }
            })
            .id();
        for (m_idx, (m_kind, m_label)) in [
            (ValueSourceMode::Literal, "Val"),
            (ValueSourceMode::Variable, "Var"),
            (ValueSourceMode::FunctionCall, "Fn"),
            (ValueSourceMode::Expression, "fx"),
        ]
        .into_iter()
        .enumerate()
        {
            let active = mode == m_kind;
            let chip = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(5), px(1)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(3)),
                    }
                    BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { Color::NONE }})
                    BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                    ActionArgSourceModeBtn { arg_index: {idx}, mode: {m_idx as u8} }
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_action_arg_source_mode_press)
                    Children [
                        Text({m_label})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(9.5),
                        }
                        TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(mode_bar).add_child(chip);
        }
        let remove_btn = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(4), px(1)),
                    border_radius: BorderRadius::all(px(3)),
                }
                RemoveActionArgBtn(idx)
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_remove_action_arg_press)
                Children [
                    @{icons::icon(Icon::X, 10.5, colors::TEXT_MUTED)}
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(mode_bar).add_child(remove_btn);
        commands.entity(header).add_child(mode_bar);
        commands.entity(arg_block).add_child(header);

        let input_entity = commands
            .spawn_scene(bsn! {
                @FeathersTextInput
                ActionArgFieldBinding { arg_index: {idx} }
                InitialFieldValue({arg_val.clone()})
                InheritableFont {
                    font: fonts::MONO,
                    font_size: size::COMPACT_FONT,
                }
                AutocompleteContext::HksCode
                on(on_field_text_changed)
            })
            .id();
        let assigned = !arg_val.trim().is_empty();
        let container_entity = commands
            .spawn_scene(bsn! {
                @FeathersTextInputContainer
                Node {
                    flex_grow: 1.0,
                    min_width: px(0),
                    min_height: px(24),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BorderColor::all(if assigned { colors::FIELD_ASSIGNED_BORDER } else { colors::FIELD_UNASSIGNED_BORDER })
            })
            .id();
        commands.entity(container_entity).add_child(input_entity);

        let val_row = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                }
            })
            .id();
        commands.entity(val_row).add_child(container_entity);

        if matches!(mode, ValueSourceMode::Variable | ValueSourceMode::FunctionCall) {
            let dd_target = if mode == ValueSourceMode::Variable {
                DropdownTarget::ActionArgVar { arg_index: idx }
            } else {
                DropdownTarget::ActionArgFn { arg_index: idx }
            };
            let drop_btn = commands
                .spawn_scene(bsn! {
                    Node {
                        height: px(24),
                        padding: UiRect::horizontal(px(6)),
                        justify_content: JustifyContent::Center,
                        align_items: AlignItems::Center,
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BackgroundColor({colors::GRAPH_PORT_BG})
                    BorderColor::all(colors::PANEL_BORDER)
                    DropdownTrigger { target: {dd_target} }
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_dropdown_trigger_press)
                    Children [
                        @{icons::icon(Icon::ChevronDown, 11.5, colors::TEXT_PRIMARY)}
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(val_row).add_child(drop_btn);
        }

        commands.entity(arg_block).add_child(val_row);

        // Structured contextual helpers for built-in action arguments
        spawn_action_arg_structured_helpers(commands, arg_block, project, callee.trim(), idx, arg_val);

        commands.entity(parent).add_child(arg_block);
    }

    let add_arg_btn = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                column_gap: px(5),
                padding: UiRect::axes(px(8), px(4)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({colors::GRAPH_PORT_BG})
            BorderColor::all(colors::PANEL_BORDER)
            AddActionArgBtn
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_add_action_arg_press)
            Children [
                @{icons::icon(Icon::Plus, 11.5, colors::TEXT_PRIMARY)}
                --
                Text("Add Argument")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(11.0),
                }
                TextColor({colors::TEXT_PRIMARY})
                Pickable::IGNORE
            ]
        })
        .id();
    commands.entity(parent).add_child(add_arg_btn);

    spawn_bool_field(commands, parent, "Await (.await())", FieldBinding::BoolFlag, awaited);
    spawn_text_field(commands, parent, "Save Result / Handle", FieldBinding::TextB, handle_name);
}

fn spawn_action_callee_chips(
    commands: &mut Commands,
    parent: Entity,
    label: &str,
    options: &[(&str, &str)],
    current: &str,
) {
    let row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(6),
            }
            Children [
                Node {
                    width: px(92),
                    flex_shrink: 0.0,
                }
                Children [
                    Text({label.to_string()})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                ]
            ]
        })
        .id();
    let chips = commands
        .spawn(Node {
            flex_grow: 1.0,
            min_width: px(0),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::Wrap,
            column_gap: px(4),
            row_gap: px(4),
            ..default()
        })
        .id();
    for &(callee_val, lbl) in options {
        let active = current == callee_val;
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(7), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({if active { colors::ROW_SELECTED_BG } else { colors::GRAPH_PORT_BG }})
                BorderColor::all(if active { colors::ROW_SELECTED_BORDER } else { colors::PANEL_BORDER })
                ActionCalleePresetChip({callee_val.to_string()})
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_action_callee_preset_chip_press)
                Children [
                    Text({lbl.to_string()})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(chips).add_child(chip);
    }
    commands.entity(row).add_child(chips);
    commands.entity(parent).add_child(row);
}

pub(super) fn apply_action_callee_preset(callee: &mut String, args: &mut Vec<String>, next_callee: &str) {
    *callee = next_callee.to_string();
    match callee.as_str() {
        "printer.show"
        | "printer.clear"
        | "printer.keep"
        | "printer.hide"
        | "story.markScene"
        | "story.markOrigin" => args.clear(),
        "printer.waitForReveal" => {
            let valid = args
                .first()
                .and_then(|s| s.trim().parse::<i64>().ok())
                .is_some_and(|v| v >= 0);
            if !valid {
                *args = vec!["8".to_string()];
            } else {
                args.truncate(1);
            }
        }
        "printer.speed" => {
            let valid = args
                .first()
                .and_then(|s| s.trim().parse::<f32>().ok())
                .is_some_and(|v| v.is_finite() && v > 0.0);
            if !valid {
                *args = vec!["1.0".to_string()];
            } else {
                args.truncate(1);
            }
        }
        "storage.save" | "storage.load" | "storage.delete" | "storage.setSuspendSlot" => {
            let valid = args
                .first()
                .is_some_and(|s| {
                    let t = s.trim();
                    !t.is_empty() && !t.starts_with('[') && !t.starts_with(".{")
                });
            if !valid {
                *args = vec!["\"continue\"".to_string()];
            } else {
                args.truncate(1);
            }
        }
        "story.sceneTitles" => {
            let valid = args.first().is_some_and(|s| s.trim().starts_with('['));
            if !valid {
                *args = vec!["[\"Chapter 1\"]".to_string()];
            } else {
                args.truncate(1);
            }
        }
        "story.input" => {
            let valid = args.first().is_some_and(|s| s.trim().starts_with(".{"));
            if !valid {
                *args = vec![".{ enabled: false }".to_string()];
            } else {
                args.truncate(1);
            }
        }
        "profile.write" => {
            if args.is_empty() {
                args.push("\"flag\"".to_string());
            }
            if args.len() < 2 {
                args.push("true".to_string());
            }
            args.truncate(2);
        }
        "profile.read" => {
            if args.is_empty() {
                args.push("\"flag\"".to_string());
            }
            args.truncate(1);
        }
        _ => {}
    }
}

fn on_action_callee_preset_chip_press(
    mut press: On<PointerPress>,
    q_chips: Query<&ActionCalleePresetChip>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(chip) = q_chips.get(press.event_target()) else {
        return;
    };
    if let Some(CommandFields::ActionCall { callee, args, .. }) = state.draft.as_mut() {
        apply_action_callee_preset(callee, args, &chip.0);
        if let Some(updated) = state.draft.clone() {
            project.apply_inspector_edit_and_save(updated);
        }
    }
    press.propagate(false);
}

fn on_action_arg_preset_chip_press(
    mut press: On<PointerPress>,
    q_chips: Query<&ActionArgPresetChip>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(chip) = q_chips.get(press.event_target()) else {
        return;
    };
    if let Some(CommandFields::ActionCall { args, .. }) = state.draft.as_mut()
        && let Some(slot) = args.get_mut(chip.arg_index)
    {
        *slot = chip.value.clone();
        if let Some(updated) = state.draft.clone() {
            project.apply_inspector_edit_and_save(updated);
        }
    }
    press.propagate(false);
}

fn spawn_action_arg_preset_chips(
    commands: &mut Commands,
    parent: Entity,
    arg_index: usize,
    options: &[(&str, &str)],
    current: &str,
) {
    if options.is_empty() {
        return;
    }
    let wrap = commands
        .spawn(Node {
            width: percent(100),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::Wrap,
            column_gap: px(4),
            row_gap: px(3),
            margin: UiRect::top(px(2)),
            ..default()
        })
        .id();
    for &(val, lbl) in options {
        let active = current.trim() == val;
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(6), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(3)),
                }
                BackgroundColor({if active { colors::ROW_SELECTED_BG } else { colors::GRAPH_PORT_BG }})
                BorderColor::all(if active { colors::ROW_SELECTED_BORDER } else { colors::PANEL_BORDER })
                ActionArgPresetChip {
                    arg_index: {arg_index},
                    value: {val.to_string()},
                }
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_action_arg_preset_chip_press)
                Children [
                    Text({lbl.to_string()})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(9.5),
                    }
                    TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(wrap).add_child(chip);
    }
    commands.entity(parent).add_child(wrap);
}

fn spawn_action_arg_structured_helpers(
    commands: &mut Commands,
    arg_block: Entity,
    project: &EditorProject,
    callee: &str,
    arg_index: usize,
    current_val: &str,
) {
    match (callee, arg_index) {
        ("ui.set", 0) => {
            spawn_action_arg_preset_chips(commands, arg_block, 0, UI_ROLE_PRESETS, current_val);
        }
        ("ui.set", 1) | ("ui.open", 0) => {
            if !project.assets.ui_scripts.is_empty() {
                spawn_dropdown_trigger_row(
                    commands,
                    arg_block,
                    "UI Screen",
                    current_val,
                    "Pick @ui screen...",
                    DropdownTarget::ActionArgUiScreen { arg_index },
                );
            }
            if callee == "ui.open" {
                spawn_action_arg_preset_chips(
                    commands,
                    arg_block,
                    0,
                    &[
                        (".title", ".title"),
                        (".menu", ".menu"),
                        (".settings", ".settings"),
                        (".save", ".save"),
                        (".load", ".load"),
                        (".history", ".history"),
                        (".gallery", ".gallery"),
                        (".book", ".book"),
                    ],
                    current_val,
                );
            }
        }
        ("profile.write" | "profile.read", 0) => {
            spawn_action_arg_preset_chips(
                commands,
                arg_block,
                0,
                &[
                    ("\"cleared\"", "cleared"),
                    ("\"route_a\"", "route_a"),
                    ("\"ending_1\"", "ending_1"),
                ],
                current_val,
            );
        }
        ("profile.write", 1) => {
            spawn_action_arg_preset_chips(
                commands,
                arg_block,
                1,
                &[("true", "true"), ("false", "false"), ("0", "0"), ("1", "1"), ("\"\"", "\"\"")],
                current_val,
            );
        }
        ("storage.save" | "storage.load" | "storage.delete" | "storage.setSuspendSlot", 0) => {
            spawn_action_arg_preset_chips(
                commands,
                arg_block,
                0,
                &[
                    ("\"continue\"", "continue"),
                    ("\"quick\"", "quick"),
                    ("\"auto\"", "auto"),
                    ("\"slot_1\"", "slot_1"),
                    ("\"slot_2\"", "slot_2"),
                ],
                current_val,
            );
        }
        ("story.sceneTitles", 0) => {
            spawn_action_arg_preset_chips(
                commands,
                arg_block,
                0,
                &[
                    ("[\"Chapter 1\"]", "Single Title"),
                    ("[\"Chapter 1\", \"Opening\"]", "Chapter + Subtitle"),
                    ("[]", "Clear"),
                ],
                current_val,
            );
        }
        ("story.input", 0) => {
            spawn_input_patch_editor(
                commands,
                arg_block,
                InputPatchTarget::ActionArg(0),
                current_val,
            );
        }
        ("printer.speed", 0) => {
            spawn_action_arg_preset_chips(
                commands,
                arg_block,
                0,
                PRINTER_SPEED_PRESETS,
                current_val,
            );
        }
        _ => {}
    }
}

fn spawn_scoped_arg_text_field(
    commands: &mut Commands,
    parent: Entity,
    label: &str,
    arg_index: usize,
    value: &str,
) {
    let input_entity = commands
        .spawn_scene(bsn! {
            @FeathersTextInput
            ScopedArgFieldBinding { arg_index: {arg_index} }
            InitialFieldValue({value.to_string()})
            InheritableFont {
                font: fonts::MONO,
                font_size: size::COMPACT_FONT,
            }
            AutocompleteContext::HksCode
            on(on_field_text_changed)
        })
        .id();
    let assigned = !value.trim().is_empty();
    let box_ent = commands
        .spawn_scene(bsn! {
            @FeathersTextInputContainer
            Node {
                flex_grow: 1.0,
                min_width: px(0),
                min_height: px(25),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BorderColor::all(if assigned { colors::FIELD_ASSIGNED_BORDER } else { colors::FIELD_UNASSIGNED_BORDER })
        })
        .id();
    commands.entity(box_ent).add_child(input_entity);
    let row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(6),
            }
            Children [
                Node {
                    width: px(92),
                    flex_shrink: 0.0,
                    overflow: Overflow::clip(),
                }
                Children [
                    Text({label.to_string()})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({if assigned { colors::TEXT_PRIMARY } else { colors::FIELD_UNASSIGNED_TEXT }})
                ]
            ]
        })
        .id();
    commands.entity(row).add_child(box_ent);
    commands.entity(parent).add_child(row);
}

fn spawn_scoped_arg_preset_chips(
    commands: &mut Commands,
    parent: Entity,
    arg_index: usize,
    options: &[(&str, &str)],
    current: &str,
) {
    let wrap = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                column_gap: px(4),
                row_gap: px(3),
            }
        })
        .id();
    for &(val, lbl) in options {
        let active = current.trim() == val;
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(6), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(3)),
                }
                BackgroundColor({if active { colors::ROW_SELECTED_BG } else { colors::GRAPH_PORT_BG }})
                BorderColor::all(if active { colors::ROW_SELECTED_BORDER } else { colors::PANEL_BORDER })
                ScopedArgPresetChip {
                    arg_index: {arg_index},
                    value: {val.to_string()},
                }
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_scoped_arg_preset_chip_press)
                Children [
                    Text({lbl.to_string()})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(9.5),
                    }
                    TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(wrap).add_child(chip);
    }
    commands.entity(parent).add_child(wrap);
}

fn on_scoped_arg_preset_chip_press(
    mut press: On<PointerPress>,
    q_chips: Query<&ScopedArgPresetChip>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(chip) = q_chips.get(press.event_target()) else {
        return;
    };
    if let Some(CommandFields::ScopedBlock { args, .. }) = state.draft.as_mut() {
        while args.len() <= chip.arg_index {
            args.push(String::new());
        }
        args[chip.arg_index] = chip.value.clone();
        if let Some(updated) = state.draft.clone() {
            project.apply_inspector_edit_and_save(updated);
        }
    }
    press.propagate(false);
}

pub(super) fn spawn_scoped_block_inspector(
    commands: &mut Commands,
    parent: Entity,
    project: &EditorProject,
    callee: &str,
    args: &[String],
) {
    match callee.trim() {
        "story.withClickSkip" => {
            spawn_inline_note(
                commands,
                parent,
                "Click-Skip Container: players can click to fast-forward animations inside this block.",
            );
        }
        "story.withInput" => {
            spawn_inline_note(
                commands,
                parent,
                "Scoped Input Policy: temporarily overrides player input inside this block.",
            );
            let current = args.first().map(String::as_str).unwrap_or(".{ enabled: false }");
            spawn_scoped_arg_text_field(commands, parent, "Patch", 0, current);
            spawn_input_patch_editor(commands, parent, InputPatchTarget::ScopedArg(0), current);
        }
        "ui.withRole" => {
            spawn_inline_note(
                commands,
                parent,
                "Scoped UI Role: temporarily swaps a UI role screen for commands inside this block.",
            );
            let role_val = args.first().map(String::as_str).unwrap_or(".dialogue");
            let screen_val = args.get(1).map(String::as_str).unwrap_or("");
            spawn_scoped_arg_text_field(commands, parent, "Role", 0, role_val);
            spawn_scoped_arg_preset_chips(commands, parent, 0, UI_ROLE_PRESETS, role_val);
            spawn_scoped_arg_text_field(commands, parent, "UI Screen", 1, screen_val);
            if !project.assets.ui_scripts.is_empty() {
                spawn_dropdown_trigger_row(
                    commands,
                    parent,
                    "Pick Screen",
                    screen_val,
                    "Pick @ui screen...",
                    DropdownTarget::ScopedArgUiScreen { arg_index: 1 },
                );
            }
        }
        _ => {
            let note = if args.is_empty() {
                format!("Scoped container block `{callee}()`")
            } else {
                format!("Scoped container block `{callee}({})`", args.join(", "))
            };
            spawn_inline_note(commands, parent, &note);
            for (idx, val) in args.iter().enumerate() {
                spawn_scoped_arg_text_field(commands, parent, &format!("Arg {}", idx + 1), idx, val);
            }
        }
    }
    spawn_add_inside_block_buttons(commands, parent, "Add Inside Scope");
}

fn spawn_input_patch_editor(
    commands: &mut Commands,
    parent: Entity,
    target: InputPatchTarget,
    current_expr: &str,
) {
    let parsed = parse_input_patch_expr(current_expr).unwrap_or_default();
    let card = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                row_gap: px(4),
                padding: UiRect::all(px(6)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({colors::GRAPH_PORT_BG.with_alpha(0.55)})
            BorderColor::all(colors::PANEL_BORDER.with_alpha(0.8))
            Children [
                Text("Input Policy Presets")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(10.0),
                }
                TextColor({colors::TEXT_MUTED})
            ]
        })
        .id();

    let presets = [
        ("Lock All", ".{ enabled: false }"),
        ("Unlock All", ".{ enabled: true }"),
        ("Stop Auto/Skip", ".{ fastForward: false, auto: false }"),
        (
            "Cutscene",
            ".{ permissions: .{ fastForward: false, auto: false, rollback: false } }",
        ),
    ];
    let preset_row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                column_gap: px(4),
                row_gap: px(3),
            }
        })
        .id();
    for (lbl, expr) in presets {
        let active = current_expr.trim() == expr;
        let btn = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(6), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(3)),
                }
                BackgroundColor({if active { colors::ROW_SELECTED_BG } else { colors::GRAPH_PORT_BG }})
                BorderColor::all(if active { colors::ROW_SELECTED_BORDER } else { colors::PANEL_BORDER })
                InputPatchPresetBtn {
                    target: {target},
                    expr: {expr.to_string()},
                }
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_input_patch_preset_press)
                Children [
                    Text({lbl})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(9.5),
                    }
                    TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(preset_row).add_child(btn);
    }
    commands.entity(card).add_child(preset_row);

    let perms = parsed.permissions.clone().unwrap_or_default();
    let rows: &[(&str, InputPatchField, Option<bool>)] = &[
        ("Enabled", InputPatchField::Enabled, parsed.enabled),
        ("Fast-Forward", InputPatchField::FastForward, parsed.fast_forward),
        ("Auto Mode", InputPatchField::Auto, parsed.auto),
        ("Perm: Advance", InputPatchField::PermAdvance, perms.advance),
        ("Perm: Pause", InputPatchField::PermPause, perms.pause),
        ("Perm: Skip", InputPatchField::PermFastForward, perms.fast_forward),
        ("Perm: Skip Movie", InputPatchField::PermSkipMovie, perms.skip_movie),
        ("Perm: Auto", InputPatchField::PermAuto, perms.auto),
        ("Perm: Hide UI", InputPatchField::PermVisibility, perms.visibility),
        ("Perm: History", InputPatchField::PermHistory, perms.history),
        ("Perm: Rollback", InputPatchField::PermRollback, perms.rollback),
    ];

    for &(lbl, field, cur_val) in rows {
        let row = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    column_gap: px(4),
                }
                Children [
                    Text({lbl})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({if cur_val.is_some() { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                ]
            })
            .id();
        let segs = commands
            .spawn_scene(bsn! {
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(2),
                }
            })
            .id();
        for (opt_val, opt_lbl) in [(None, "—"), (Some(true), "On"), (Some(false), "Off")] {
            let active = cur_val == opt_val;
            let pill = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(5), px(1)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(3)),
                    }
                    BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG }})
                    BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                    InputPatchToggleBtn {
                        target: {target},
                        field: {field},
                        value: {opt_val},
                    }
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_input_patch_toggle_press)
                    Children [
                        Text({opt_lbl})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(9.0),
                        }
                        TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(segs).add_child(pill);
        }
        commands.entity(row).add_child(segs);
        commands.entity(card).add_child(row);
    }

    commands.entity(parent).add_child(card);
}

pub(super) fn apply_input_patch_field(
    patch: &mut InputPatchModel,
    field: InputPatchField,
    value: Option<bool>,
) {
    match field {
        InputPatchField::Enabled => patch.enabled = value,
        InputPatchField::FastForward => patch.fast_forward = value,
        InputPatchField::Auto => patch.auto = value,
        _ => {
            let perms = patch
                .permissions
                .get_or_insert_with(InputPermissionsModel::default);
            match field {
                InputPatchField::PermAdvance => perms.advance = value,
                InputPatchField::PermPause => perms.pause = value,
                InputPatchField::PermFastForward => perms.fast_forward = value,
                InputPatchField::PermSkipMovie => perms.skip_movie = value,
                InputPatchField::PermAuto => perms.auto = value,
                InputPatchField::PermVisibility => perms.visibility = value,
                InputPatchField::PermHistory => perms.history = value,
                InputPatchField::PermRollback => perms.rollback = value,
                _ => {}
            }
            if perms.is_empty() {
                patch.permissions = None;
            }
        }
    }
}

fn get_input_patch_slot(draft: &mut CommandFields, target: InputPatchTarget) -> Option<&mut String> {
    match (draft, target) {
        (CommandFields::ActionCall { args, .. }, InputPatchTarget::ActionArg(idx))
        | (CommandFields::ScopedBlock { args, .. }, InputPatchTarget::ScopedArg(idx)) => {
            while args.len() <= idx {
                args.push(".{}".to_string());
            }
            args.get_mut(idx)
        }
        _ => None,
    }
}

fn on_input_patch_preset_press(
    mut press: On<PointerPress>,
    q_btns: Query<&InputPatchPresetBtn>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(btn) = q_btns.get(press.event_target()) else {
        return;
    };
    if let Some(draft) = state.draft.as_mut()
        && let Some(slot) = get_input_patch_slot(draft, btn.target)
    {
        *slot = btn.expr.clone();
        if let Some(updated) = state.draft.clone() {
            project.apply_inspector_edit_and_save(updated);
        }
    }
    press.propagate(false);
}

fn on_input_patch_toggle_press(
    mut press: On<PointerPress>,
    q_btns: Query<&InputPatchToggleBtn>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(&btn) = q_btns.get(press.event_target()) else {
        return;
    };
    if let Some(draft) = state.draft.as_mut()
        && let Some(slot) = get_input_patch_slot(draft, btn.target)
    {
        let mut patch = parse_input_patch_expr(slot).unwrap_or_default();
        apply_input_patch_field(&mut patch, btn.field, btn.value);
        *slot = format_input_patch_expr(&patch);
        if let Some(updated) = state.draft.clone() {
            project.apply_inspector_edit_and_save(updated);
        }
    }
    press.propagate(false);
}
