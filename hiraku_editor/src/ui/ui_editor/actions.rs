use super::components::{
    QuickEnabledExprChip, QuickOnClickExprChip, QuickVisibleExprChip, ToggleOnClickCodeModeBtn,
    UiFieldInput, UiFieldKind,
};
use super::inspector::spawn_single_field_row;
use super::state::{UiEditorState, apply_ui_source_edit, quick_hash};
use crate::layout::Tooltip;
use crate::model::EditorProject;
use crate::model::ui_document::{
    parse_ui_document_entry, update_widget_button_image, update_widget_color,
    update_widget_content, update_widget_enabled, update_widget_font_size,
    update_widget_hovered_button_image, update_widget_on_click, update_widget_rect,
    update_widget_visible,
};
use crate::theme::colors;
use bevy::feathers::constants::fonts;
use bevy::input_focus::InputFocus;
use bevy::picking::cursor::EntityCursor;
use bevy::prelude::*;
use bevy::text::{EditableText, FontSourceTemplate, TextEditChange};
use bevy::window::SystemCursorIcon;

pub(super) fn on_toggle_on_click_code_mode(
    mut press: On<PointerPress>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    state.on_click_code_mode = !state.on_click_code_mode;
    state.inspector_dirty = true;
    press.propagate(false);
}

pub(super) fn on_quick_on_click_chip_press(
    mut press: On<PointerPress>,
    q_chips: Query<&QuickOnClickExprChip>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(chip) = q_chips.get(press.event_target()) else {
        return;
    };
    press.propagate(false);
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(sel_id) = state.selected_widget else {
        return;
    };
    let Some(node) = state.model.node(sel_id).cloned() else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let updated = update_widget_on_click(&source, &node, &chip.0);
    if updated != source {
        apply_ui_source_edit(&mut project, &mut state, updated);
    }
}

pub(super) fn on_quick_visible_chip_press(
    mut press: On<PointerPress>,
    q_chips: Query<&QuickVisibleExprChip>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(chip) = q_chips.get(press.event_target()) else {
        return;
    };
    press.propagate(false);
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(sel_id) = state.selected_widget else {
        return;
    };
    let Some(node) = state.model.node(sel_id).cloned() else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let updated = update_widget_visible(&source, &node, &chip.0);
    if updated != source {
        apply_ui_source_edit(&mut project, &mut state, updated);
    }
}

pub(super) fn on_quick_enabled_chip_press(
    mut press: On<PointerPress>,
    q_chips: Query<&QuickEnabledExprChip>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(chip) = q_chips.get(press.event_target()) else {
        return;
    };
    press.propagate(false);
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(sel_id) = state.selected_widget else {
        return;
    };
    let Some(node) = state.model.node(sel_id).cloned() else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let updated = update_widget_enabled(&source, &node, &chip.0);
    if updated != source {
        apply_ui_source_edit(&mut project, &mut state, updated);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ParsedUiClickAction {
    None,
    Goto(String),
    OpenUi(String),
    Close(String),
    PlayBgm(String),
    StopBgm,
    SetState { var: String, value: String },
    Save(String),
    Load(String),
    Custom(String),
}

pub(super) fn strip_unit_tail(raw: &str) -> &str {
    let t = raw.trim();
    t.strip_suffix("; ()")
        .or_else(|| t.strip_suffix(";()"))
        .map(str::trim)
        .unwrap_or(t)
}

pub(super) fn unquote_hks_literal(raw: &str) -> String {
    let t = raw.trim();
    if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        t[1..t.len() - 1].to_string()
    } else {
        t.to_string()
    }
}

pub(super) fn parse_ui_click_action(raw: &str) -> ParsedUiClickAction {
    let t = strip_unit_tail(raw);
    if t.is_empty() {
        return ParsedUiClickAction::None;
    }
    if let Some(inner) = t.strip_prefix("story.goto(").and_then(|s| s.strip_suffix(')')) {
        return ParsedUiClickAction::Goto(inner.trim().to_string());
    }
    if let Some(inner) = t.strip_prefix("ui.open(").and_then(|s| s.strip_suffix(')')) {
        return ParsedUiClickAction::OpenUi(inner.trim().to_string());
    }
    if t == "close()" || t == "ui.close()" {
        return ParsedUiClickAction::Close(String::new());
    }
    if let Some(inner) = t.strip_prefix("close(").and_then(|s| s.strip_suffix(')')) {
        return ParsedUiClickAction::Close(inner.trim().to_string());
    }
    if let Some(inner) = t
        .strip_prefix("audio.playBgm(")
        .and_then(|s| s.strip_suffix(')'))
    {
        let first_arg = inner.split(',').next().unwrap_or("").trim();
        return ParsedUiClickAction::PlayBgm(unquote_hks_literal(first_arg));
    }
    if t == "audio.stopBgm()" {
        return ParsedUiClickAction::StopBgm;
    }
    if let Some(inner) = t.strip_prefix("storage.save(").and_then(|s| s.strip_suffix(')')) {
        return ParsedUiClickAction::Save(inner.trim().to_string());
    }
    if let Some(inner) = t.strip_prefix("storage.load(").and_then(|s| s.strip_suffix(')')) {
        return ParsedUiClickAction::Load(inner.trim().to_string());
    }
    // Simple state assignment: `var_name = expr` (no `;`, no `==`, `!=`, `<=`, `>=`)
    if !t.contains(';')
        && let Some(eq_pos) = t.find('=')
        && t.as_bytes().get(eq_pos + 1) != Some(&b'=')
        && eq_pos > 0
        && !matches!(t.as_bytes().get(eq_pos - 1), Some(b'!' | b'<' | b'>' | b'='))
    {
        let lhs = t[..eq_pos].trim();
        let rhs = t[eq_pos + 1..].trim();
        if !lhs.is_empty()
            && lhs
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
            && !rhs.is_empty()
        {
            return ParsedUiClickAction::SetState {
                var: lhs.to_string(),
                value: rhs.to_string(),
            };
        }
    }
    ParsedUiClickAction::Custom(t.to_string())
}

pub(super) fn format_close_action(arg: &str) -> String {
    let t = arg.trim();
    if t.is_empty() {
        "close()".to_string()
    } else if (t.starts_with('"') && t.ends_with('"'))
        || t.starts_with('.')
        || t == "true"
        || t == "false"
        || t.parse::<i64>().is_ok()
    {
        format!("close({t})")
    } else {
        let esc = t.replace('\\', "\\\\").replace('"', "\\\"");
        format!("close(\"{esc}\")")
    }
}

pub(super) fn format_play_bgm_action(track: &str) -> String {
    let clean = unquote_hks_literal(track);
    let esc = clean.replace('\\', "\\\\").replace('"', "\\\"");
    format!("audio.playBgm(\"{esc}\"); ()")
}

pub(super) fn on_ui_field_changed(
    change: On<TextEditChange>,
    focus: Res<InputFocus>,
    q_fields: Query<(&UiFieldInput, &EditableText)>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    if focus.get() != Some(change.event_target()) {
        return;
    }
    let Ok((field, editable)) = q_fields.get(change.event_target()) else {
        return;
    };
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(sel_id) = state.selected_widget else {
        return;
    };
    let Some(node) = state.model.node(sel_id).cloned() else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };

    let val_owned = editable.value().to_string();
    let val = val_owned.trim();
    let parent_rect = state.model.coord_reference_rect(sel_id, project.canvas_size);
    let r = node.resolved_rect;

    let updated = match field.0 {
        UiFieldKind::PosX => {
            let Ok(x) = val.parse::<f32>() else { return };
            update_widget_rect(&source, &node, parent_rect, x, r[1], r[2], r[3])
        }
        UiFieldKind::PosY => {
            let Ok(y) = val.parse::<f32>() else { return };
            update_widget_rect(&source, &node, parent_rect, r[0], y, r[2], r[3])
        }
        UiFieldKind::Width => {
            let Ok(w) = val.parse::<f32>() else { return };
            update_widget_rect(&source, &node, parent_rect, r[0], r[1], w, r[3])
        }
        UiFieldKind::Height => {
            let Ok(h) = val.parse::<f32>() else { return };
            update_widget_rect(&source, &node, parent_rect, r[0], r[1], r[2], h)
        }
        UiFieldKind::Content => update_widget_content(&source, &node, val),
        UiFieldKind::FontSize => {
            let Ok(fs) = val.parse::<f32>() else { return };
            update_widget_font_size(&source, &node, fs)
        }
        UiFieldKind::ColorRgba => {
            let parts: Vec<f32> = val
                .split(',')
                .filter_map(|p| p.trim().parse::<f32>().ok())
                .collect();
            if parts.len() < 3 {
                return;
            }
            let a = parts.get(3).copied().unwrap_or(1.0);
            update_widget_color(&source, &node, parts[0], parts[1], parts[2], a)
        }
        UiFieldKind::Visible => update_widget_visible(&source, &node, val),
        UiFieldKind::Enabled => update_widget_enabled(&source, &node, val),
        UiFieldKind::ButtonImage => update_widget_button_image(&source, &node, val),
        UiFieldKind::HoveredButtonImage => update_widget_hovered_button_image(&source, &node, val),
        UiFieldKind::OnClick => update_widget_on_click(&source, &node, val),
        UiFieldKind::OnClickCloseVal => {
            update_widget_on_click(&source, &node, &format_close_action(val))
        }
        UiFieldKind::OnClickBgmTrack => {
            update_widget_on_click(&source, &node, &format_play_bgm_action(val))
        }
        UiFieldKind::OnClickStateVar => {
            let cur_val = match parse_ui_click_action(node.on_click_raw.as_deref().unwrap_or("")) {
                ParsedUiClickAction::SetState { value, .. } => value,
                _ => "\"\"".to_string(),
            };
            if val.is_empty() {
                return;
            }
            update_widget_on_click(&source, &node, &format!("{val} = {cur_val}"))
        }
        UiFieldKind::OnClickStateVal => {
            let cur_var = match parse_ui_click_action(node.on_click_raw.as_deref().unwrap_or("")) {
                ParsedUiClickAction::SetState { var, .. } => var,
                _ => state
                    .model
                    .outline
                    .state_vars
                    .first()
                    .map(|sv| sv.name.clone())
                    .unwrap_or_else(|| "selected".to_string()),
            };
            let rhs = if val.is_empty() { "\"\"" } else { val };
            update_widget_on_click(&source, &node, &format!("{cur_var} = {rhs}"))
        }
    };

    if updated != source && hiraku_script::parse_program(&updated).is_ok() {
        state.model = parse_ui_document_entry(
            &updated,
            project.canvas_size,
            state.active_entry.as_deref(),
        );
        state.last_doc_source_hash = quick_hash(&updated);
        project.update_raw_source(&path, updated);
        state.canvas_dirty = true;
        state.diag_dirty = true;
    }
}

pub(super) fn spawn_button_action_section(
    commands: &mut Commands,
    insp_ent: Entity,
    project: &EditorProject,
    state: &UiEditorState,
    node: &crate::model::ui_document::UiWidgetNode,
) {
    let bi_val = node
        .button_image
        .as_ref()
        .map_or(String::new(), |p| p.raw.clone());
    let hi_val = node
        .hovered_button_image
        .as_ref()
        .map_or(String::new(), |p| p.raw.clone());
    let oc_val = node.on_click_raw.clone().unwrap_or_default();
    let bi_row =
        spawn_single_field_row(commands, "Button Image", UiFieldKind::ButtonImage, bi_val);
    let hi_row = spawn_single_field_row(
        commands,
        "Hovered Image",
        UiFieldKind::HoveredButtonImage,
        hi_val,
    );
    commands.entity(insp_ent).add_children(&[bi_row, hi_row]);

    let parsed_action = parse_ui_click_action(&oc_val);
    let show_raw_code =
        state.on_click_code_mode || matches!(parsed_action, ParsedUiClickAction::Custom(_));
    let oc_card = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                row_gap: px(5),
                padding: UiRect::all(px(6)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({colors::GRAPH_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                }
                Children [
                    Text("On Click Action")
                    TextFont { font: FontSourceTemplate::Handle(fonts::BOLD), font_size: FontSize::Px(10.5) }
                    TextColor({colors::TEXT_PRIMARY})
                    --
                    Node {
                        padding: UiRect::axes(px(5), px(1)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(3)),
                    }
                    BackgroundColor({if show_raw_code { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG }})
                    BorderColor::all(if show_raw_code { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                    ToggleOnClickCodeModeBtn
                    Tooltip("Toggle structured action picker / raw HKS code")
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_toggle_on_click_code_mode)
                    Children [
                        Text("Code")
                        TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(9.5) }
                        TextColor({if show_raw_code { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                        Pickable::IGNORE
                    ]
                ]
            ]
        })
        .id();

    let active_ui_path = state.active_doc.as_deref().unwrap_or("ui/screen.hks");
    let first_story = project
        .documents
        .keys()
        .find(|p| !project.is_ui_script(p))
        .map(|p| EditorProject::format_relative_script_target(active_ui_path, p))
        .unwrap_or_else(|| "@root.startup".to_string());
    let ui_fn_ref = |target_path: &str| -> String {
        let mod_ref = EditorProject::format_relative_script_target(active_ui_path, target_path);
        let fn_name = project
            .documents
            .get(target_path)
            .and_then(|d| hiraku_script::parse_program(&d.source).ok())
            .and_then(|p| hiraku_ui::exported_ui_functions(&p).into_iter().next())
            .unwrap_or_else(|| "view".to_string());
        format!("{mod_ref}.{fn_name}")
    };
    let first_ui = project
        .documents
        .keys()
        .find(|p| project.is_ui_script(p))
        .map(|p| ui_fn_ref(p))
        .unwrap_or_else(|| "@root.ui.title.view".to_string());

    let first_bgm = project
        .assets
        .engine_catalog
        .music
        .first()
        .map(|m| m.id.clone())
        .unwrap_or_else(|| "theme".to_string());
    let first_state_var = state
        .model
        .outline
        .state_vars
        .first()
        .map(|sv| sv.name.clone())
        .unwrap_or_else(|| "selected".to_string());

    let raw_on_click = node.on_click_raw.as_deref().unwrap_or("");
    let action_presets = [
        ("None", String::new(), matches!(parsed_action, ParsedUiClickAction::None)),
        (
            "Goto Script",
            format!("story.goto({first_story})"),
            matches!(parsed_action, ParsedUiClickAction::Goto(_)),
        ),
        (
            "Open UI",
            format!("ui.open({first_ui})"),
            matches!(parsed_action, ParsedUiClickAction::OpenUi(_)),
        ),
        (
            "Close",
            "close()".to_string(),
            matches!(parsed_action, ParsedUiClickAction::Close(_)),
        ),
        (
            "Start Game",
            "close(\"newGame\")".to_string(),
            raw_on_click.contains("close(\"newGame\")")
                || raw_on_click.contains("close(\"start\")"),
        ),
        (
            "Play BGM",
            format_play_bgm_action(&first_bgm),
            matches!(parsed_action, ParsedUiClickAction::PlayBgm(_)),
        ),
        (
            "Stop BGM",
            "audio.stopBgm(); ()".to_string(),
            matches!(parsed_action, ParsedUiClickAction::StopBgm),
        ),
        (
            "Set State",
            format!("{first_state_var} = \"\""),
            matches!(parsed_action, ParsedUiClickAction::SetState { .. }),
        ),
        (
            "Save",
            "storage.save(\"slot_1\"); ()".to_string(),
            matches!(parsed_action, ParsedUiClickAction::Save(_)),
        ),
        (
            "Load",
            "storage.load(\"slot_1\"); ()".to_string(),
            matches!(parsed_action, ParsedUiClickAction::Load(_)),
        ),
        (
            "Auto",
            "preferences.setAutoDialogue(!dialogue.autoEnabled); ()".to_string(),
            raw_on_click.contains("setAutoDialogue"),
        ),
        (
            "Skip",
            "preferences.setFastForward(!dialogue.fastForwardEnabled); ()".to_string(),
            raw_on_click.contains("setFastForward"),
        ),
        (
            "Hide UI",
            "story.hideInterface(); ()".to_string(),
            raw_on_click.contains("hideInterface"),
        ),
        (
            "Voice",
            "audio.playVoice(dialogue.voice); ()".to_string(),
            raw_on_click.contains("playVoice"),
        ),
        (
            "Exit",
            "exit(); ()".to_string(),
            raw_on_click.trim().starts_with("exit()"),
        ),
    ];

    let preset_wrap = commands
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
    for (lbl, expr, active) in action_presets {
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(6), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(3)),
                }
                BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG }})
                BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                QuickOnClickExprChip({expr})
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_quick_on_click_chip_press)
                Children [
                    Text({lbl})
                    TextFont { font: FontSourceTemplate::Handle(fonts::REGULAR), font_size: FontSize::Px(10.0) }
                    TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(preset_wrap).add_child(chip);
    }
    commands.entity(oc_card).add_child(preset_wrap);

    if !show_raw_code {
        match &parsed_action {
            ParsedUiClickAction::Goto(cur_target) => {
                let target_wrap = commands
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
                for p in project
                    .documents
                    .keys()
                    .filter(|p| !project.is_ui_script(p))
                {
                    let rel = EditorProject::format_relative_script_target(active_ui_path, p);
                    let active = cur_target == &rel;
                    let expr = format!("story.goto({rel})");
                    let chip = commands
                        .spawn_scene(bsn! {
                            Node {
                                padding: UiRect::axes(px(5), px(2)),
                                border: UiRect::all(px(1)),
                                border_radius: BorderRadius::all(px(3)),
                            }
                            BackgroundColor({if active { colors::ROW_SELECTED_BG } else { colors::GRAPH_PORT_BG }})
                            BorderColor::all(if active { colors::ROW_SELECTED_BORDER } else { colors::PANEL_BORDER })
                            QuickOnClickExprChip({expr})
                            EntityCursor::System(SystemCursorIcon::Pointer)
                            on(on_quick_on_click_chip_press)
                            Children [
                                Text({rel})
                                TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(9.5) }
                                TextColor({colors::TEXT_PRIMARY})
                                Pickable::IGNORE
                            ]
                        })
                        .id();
                    commands.entity(target_wrap).add_child(chip);
                }
                commands.entity(oc_card).add_child(target_wrap);
            }
            ParsedUiClickAction::OpenUi(cur_target) => {
                let target_wrap = commands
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
                for p in project
                    .documents
                    .keys()
                    .filter(|p| project.is_ui_script(p))
                {
                    let rel = ui_fn_ref(p);
                    let active = cur_target == &rel;
                    let expr = format!("ui.open({rel})");
                    let chip = commands
                        .spawn_scene(bsn! {
                            Node {
                                padding: UiRect::axes(px(5), px(2)),
                                border: UiRect::all(px(1)),
                                border_radius: BorderRadius::all(px(3)),
                            }
                            BackgroundColor({if active { colors::ROW_SELECTED_BG } else { colors::GRAPH_PORT_BG }})
                            BorderColor::all(if active { colors::ROW_SELECTED_BORDER } else { colors::PANEL_BORDER })
                            QuickOnClickExprChip({expr})
                            EntityCursor::System(SystemCursorIcon::Pointer)
                            on(on_quick_on_click_chip_press)
                            Children [
                                Text({rel})
                                TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(9.5) }
                                TextColor({colors::TEXT_PRIMARY})
                                Pickable::IGNORE
                            ]
                        })
                        .id();
                    commands.entity(target_wrap).add_child(chip);
                }
                for role in [".settings", ".save", ".load", ".history", ".menu"] {
                    let active = cur_target == role;
                    let expr = format!("ui.open({role})");
                    let chip = commands
                        .spawn_scene(bsn! {
                            Node {
                                padding: UiRect::axes(px(5), px(2)),
                                border: UiRect::all(px(1)),
                                border_radius: BorderRadius::all(px(3)),
                            }
                            BackgroundColor({if active { colors::ROW_SELECTED_BG } else { colors::GRAPH_PORT_BG }})
                            BorderColor::all(if active { colors::ROW_SELECTED_BORDER } else { colors::PANEL_BORDER })
                            QuickOnClickExprChip({expr})
                            EntityCursor::System(SystemCursorIcon::Pointer)
                            on(on_quick_on_click_chip_press)
                            Children [
                                Text({role})
                                TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(9.5) }
                                TextColor({colors::TEXT_MUTED})
                                Pickable::IGNORE
                            ]
                        })
                        .id();
                    commands.entity(target_wrap).add_child(chip);
                }
                commands.entity(oc_card).add_child(target_wrap);
            }
            ParsedUiClickAction::Close(cur_val) => {
                let val_row = spawn_single_field_row(
                    commands,
                    "Return Value",
                    UiFieldKind::OnClickCloseVal,
                    cur_val.clone(),
                );
                commands.entity(oc_card).add_child(val_row);
                let val_wrap = commands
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
                for (lbl, expr) in [
                    ("close()", "close()"),
                    ("\"newGame\"", "close(\"newGame\")"),
                    ("\"continue\"", "close(\"continue\")"),
                    ("\"load\"", "close(\"load\")"),
                    ("\"settings\"", "close(\"settings\")"),
                    ("\"extra\"", "close(\"extra\")"),
                ] {
                    let active = format_close_action(cur_val) == expr;
                    let chip = commands
                        .spawn_scene(bsn! {
                            Node {
                                padding: UiRect::axes(px(5), px(2)),
                                border: UiRect::all(px(1)),
                                border_radius: BorderRadius::all(px(3)),
                            }
                            BackgroundColor({if active { colors::ROW_SELECTED_BG } else { colors::GRAPH_PORT_BG }})
                            BorderColor::all(if active { colors::ROW_SELECTED_BORDER } else { colors::PANEL_BORDER })
                            QuickOnClickExprChip({expr.to_string()})
                            EntityCursor::System(SystemCursorIcon::Pointer)
                            on(on_quick_on_click_chip_press)
                            Children [
                                Text({lbl})
                                TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(9.5) }
                                TextColor({colors::TEXT_PRIMARY})
                                Pickable::IGNORE
                            ]
                        })
                        .id();
                    commands.entity(val_wrap).add_child(chip);
                }
                commands.entity(oc_card).add_child(val_wrap);
            }
            ParsedUiClickAction::PlayBgm(cur_track) => {
                let track_row = spawn_single_field_row(
                    commands,
                    "BGM Track",
                    UiFieldKind::OnClickBgmTrack,
                    cur_track.clone(),
                );
                commands.entity(oc_card).add_child(track_row);
                let bgm_wrap = commands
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
                for entry in &project.assets.engine_catalog.music {
                    let active = cur_track == &entry.id;
                    let expr = format_play_bgm_action(&entry.id);
                    let lbl = entry.id.clone();
                    let chip = commands
                        .spawn_scene(bsn! {
                            Node {
                                padding: UiRect::axes(px(5), px(2)),
                                border: UiRect::all(px(1)),
                                border_radius: BorderRadius::all(px(3)),
                            }
                            BackgroundColor({if active { colors::ROW_SELECTED_BG } else { colors::GRAPH_PORT_BG }})
                            BorderColor::all(if active { colors::ROW_SELECTED_BORDER } else { colors::PANEL_BORDER })
                            QuickOnClickExprChip({expr})
                            EntityCursor::System(SystemCursorIcon::Pointer)
                            on(on_quick_on_click_chip_press)
                            Children [
                                Text({lbl})
                                TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(9.5) }
                                TextColor({colors::TEXT_PRIMARY})
                                Pickable::IGNORE
                            ]
                        })
                        .id();
                    commands.entity(bgm_wrap).add_child(chip);
                }
                commands.entity(oc_card).add_child(bgm_wrap);
            }
            ParsedUiClickAction::SetState { var, value } => {
                let var_row = spawn_single_field_row(
                    commands,
                    "State Var",
                    UiFieldKind::OnClickStateVar,
                    var.clone(),
                );
                let val_row = spawn_single_field_row(
                    commands,
                    "State Value",
                    UiFieldKind::OnClickStateVal,
                    value.clone(),
                );
                commands.entity(oc_card).add_children(&[var_row, val_row]);
                if !state.model.outline.state_vars.is_empty() {
                    let sv_wrap = commands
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
                    for sv in &state.model.outline.state_vars {
                        let active = var == &sv.name;
                        let expr = format!("{} = {}", sv.name, value);
                        let lbl = sv.name.clone();
                        let chip = commands
                            .spawn_scene(bsn! {
                                Node {
                                    padding: UiRect::axes(px(5), px(2)),
                                    border: UiRect::all(px(1)),
                                    border_radius: BorderRadius::all(px(3)),
                                }
                                BackgroundColor({if active { colors::ROW_SELECTED_BG } else { colors::GRAPH_PORT_BG }})
                                BorderColor::all(if active { colors::ROW_SELECTED_BORDER } else { colors::PANEL_BORDER })
                                QuickOnClickExprChip({expr})
                                EntityCursor::System(SystemCursorIcon::Pointer)
                                on(on_quick_on_click_chip_press)
                                Children [
                                    Text({lbl})
                                    TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(9.5) }
                                    TextColor({colors::TEXT_PRIMARY})
                                    Pickable::IGNORE
                                ]
                            })
                            .id();
                        commands.entity(sv_wrap).add_child(chip);
                    }
                    commands.entity(oc_card).add_child(sv_wrap);
                }
                let qv_wrap = commands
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
                for (lbl, v_expr) in [
                    ("Clear (\"\")", "\"\""),
                    ("true", "true"),
                    ("false", "false"),
                    ("0", "0"),
                    ("1", "1"),
                ] {
                    let active = value.trim() == v_expr;
                    let expr = format!("{var} = {v_expr}");
                    let chip = commands
                        .spawn_scene(bsn! {
                            Node {
                                padding: UiRect::axes(px(5), px(2)),
                                border: UiRect::all(px(1)),
                                border_radius: BorderRadius::all(px(3)),
                            }
                            BackgroundColor({if active { colors::ROW_SELECTED_BG } else { colors::GRAPH_PORT_BG }})
                            BorderColor::all(if active { colors::ROW_SELECTED_BORDER } else { colors::PANEL_BORDER })
                            QuickOnClickExprChip({expr})
                            EntityCursor::System(SystemCursorIcon::Pointer)
                            on(on_quick_on_click_chip_press)
                            Children [
                                Text({lbl})
                                TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(9.5) }
                                TextColor({colors::TEXT_MUTED})
                                Pickable::IGNORE
                            ]
                        })
                        .id();
                    commands.entity(qv_wrap).add_child(chip);
                }
                commands.entity(oc_card).add_child(qv_wrap);
            }
            ParsedUiClickAction::Save(slot) | ParsedUiClickAction::Load(slot) => {
                let is_save = matches!(parsed_action, ParsedUiClickAction::Save(_));
                let fn_name = if is_save {
                    "storage.save"
                } else {
                    "storage.load"
                };
                let slot_row = commands
                    .spawn_scene(bsn! {
                        Node {
                            width: percent(100),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            column_gap: px(4),
                        }
                    })
                    .id();
                for s in ["\"slot_1\"", "\"slot_2\"", "\"slot_3\"", "\"quick\""] {
                    let active = slot == s;
                    let expr = format!("{fn_name}({s}); ()");
                    let chip = commands
                        .spawn_scene(bsn! {
                            Node {
                                padding: UiRect::axes(px(6), px(2)),
                                border: UiRect::all(px(1)),
                                border_radius: BorderRadius::all(px(3)),
                            }
                            BackgroundColor({if active { colors::ROW_SELECTED_BG } else { colors::GRAPH_PORT_BG }})
                            BorderColor::all(if active { colors::ROW_SELECTED_BORDER } else { colors::PANEL_BORDER })
                            QuickOnClickExprChip({expr})
                            EntityCursor::System(SystemCursorIcon::Pointer)
                            on(on_quick_on_click_chip_press)
                            Children [
                                Text({format!("Slot {s}")})
                                TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(9.5) }
                                TextColor({colors::TEXT_PRIMARY})
                                Pickable::IGNORE
                            ]
                        })
                        .id();
                    commands.entity(slot_row).add_child(chip);
                }
                commands.entity(oc_card).add_child(slot_row);
            }
            _ => {}
        }
    }

    if show_raw_code {
        let oc_row =
            spawn_single_field_row(commands, "onClick { ... }", UiFieldKind::OnClick, oc_val);
        commands.entity(oc_card).add_child(oc_row);
    }
    commands.entity(insp_ent).add_child(oc_card);
}

pub(super) const ON_CHANGE_PRESETS: &[(&str, &str)] = &[
    (
        "Master Vol",
        "{ v: Float -> preferences.setMasterVolume(v); () }",
    ),
    ("BGM Vol", "{ v: Float -> audio.setBgmVolume(v); () }"),
    ("SFX Vol", "{ v: Float -> audio.setSfxVolume(v); () }"),
    ("Voice Vol", "{ v: Float -> audio.setVoiceVolume(v); () }"),
    (
        "Auto Delay",
        "{ v: Float -> preferences.setAutoDelay(v); () }",
    ),
    (
        "Fullscreen",
        "{ v: Bool -> preferences.setFullscreen(v); () }",
    ),
    ("Bool", "{ v: Bool -> () }"),
    ("String", "{ v: String -> () }"),
];
