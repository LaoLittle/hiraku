use super::actions::ON_CHANGE_PRESETS;
use super::components::{
    AddUiModifierChip, QuickModifierPresetChip, RemoveUiModifierBtn, SelectModifierCategoryBtn,
    UiFieldSeed, UiModifierValueInput,
};
use super::inspector::spawn_section_title;
use super::state::{UiEditorState, apply_ui_source_edit, quick_hash};
use crate::layout::Tooltip;
use crate::model::EditorProject;
use crate::model::ui_document::{
    UiModifierCategory, parse_ui_document_entry, remove_widget_modifier_at, ui_modifier_catalog,
    ui_modifier_spec, upsert_widget_modifier, upsert_widget_modifier_at,
};
use crate::theme::colors;
use bevy::feathers::constants::fonts;
use bevy::feathers::controls::{FeathersTextInput, FeathersTextInputContainer};
use bevy::input_focus::InputFocus;
use bevy::picking::cursor::EntityCursor;
use bevy::prelude::*;
use bevy::text::{EditableText, FontSourceTemplate, TextEditChange};
use bevy::window::SystemCursorIcon;

pub(super) fn on_select_modifier_category_press(
    mut press: On<PointerPress>,
    q_btns: Query<&SelectModifierCategoryBtn>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(btn) = q_btns.get(press.event_target()) {
        state.modifier_category = btn.0;
        state.inspector_dirty = true;
        press.propagate(false);
    }
}

pub(super) fn on_add_modifier_chip_press(
    mut press: On<PointerPress>,
    q_chips: Query<&AddUiModifierChip>,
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
    let default_val = ui_modifier_spec(&chip.0)
        .map(|s| s.default_syntax)
        .unwrap_or("()");
    let updated = upsert_widget_modifier(&source, &node, &chip.0, default_val);
    if updated != source {
        apply_ui_source_edit(&mut project, &mut state, updated);
    }
}

pub(super) fn on_remove_modifier_press(
    mut press: On<PointerPress>,
    q_btns: Query<&RemoveUiModifierBtn>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(btn) = q_btns.get(press.event_target()) else {
        return;
    };
    press.propagate(false);
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(sel_id) = state.selected_widget else {
        return;
    };
    let Some(modifier) = state
        .model
        .node(sel_id)
        .and_then(|n| n.modifiers.get(btn.0))
        .cloned()
    else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let updated = remove_widget_modifier_at(&source, &modifier);
    if updated != source {
        apply_ui_source_edit(&mut project, &mut state, updated);
    }
}

pub(super) fn on_quick_modifier_preset_press(
    mut press: On<PointerPress>,
    q_chips: Query<&QuickModifierPresetChip>,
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
    let Some(modifier) = state
        .model
        .node(sel_id)
        .and_then(|n| n.modifiers.get(chip.modifier_index))
        .cloned()
    else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let updated = upsert_widget_modifier_at(&source, &modifier, &chip.value);
    if updated != source {
        apply_ui_source_edit(&mut project, &mut state, updated);
    }
}

pub(super) fn on_ui_modifier_value_changed(
    change: On<TextEditChange>,
    focus: Res<InputFocus>,
    q_inputs: Query<(&UiModifierValueInput, &EditableText)>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    if focus.get() != Some(change.event_target()) {
        return;
    }
    let Ok((input, editable)) = q_inputs.get(change.event_target()) else {
        return;
    };
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(sel_id) = state.selected_widget else {
        return;
    };
    let Some(modifier) = state
        .model
        .node(sel_id)
        .and_then(|n| n.modifiers.get(input.0))
        .cloned()
    else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let val = editable.value().to_string();
    let updated = upsert_widget_modifier_at(&source, &modifier, &val);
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

pub(super) fn spawn_modifiers_section(
    commands: &mut Commands,
    insp_ent: Entity,
    state: &UiEditorState,
    node: &crate::model::ui_document::UiWidgetNode,
) {
    // 1. Applied Modifiers list (excluding `at`/`size` which are in TRANSFORM)
    let visible_mods: Vec<(usize, &crate::model::ui_document::UiModifier)> = node
        .modifiers
        .iter()
        .enumerate()
        .filter(|(_, m)| !matches!(m.method.as_str(), "at" | "size"))
        .collect();

    let applied_hdr = spawn_section_title(
        commands,
        &format!("MODIFIERS ({})", visible_mods.len()),
    );
    commands.entity(insp_ent).add_child(applied_hdr);

    for (mod_idx, m) in visible_mods {
        let method_lbl = format!(".{}", m.method);
        let cat_lbl = m.category.label();
        let edit_seed = m.edit_value();
        let mod_card = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    row_gap: px(4),
                    padding: UiRect::all(px(5)),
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
                        Node {
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            column_gap: px(5),
                        }
                        Children [
                            Text({method_lbl})
                            TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(10.5) }
                            TextColor({colors::CALL_CYAN})
                            --
                            Text({cat_lbl})
                            TextFont { font: FontSourceTemplate::Handle(fonts::REGULAR), font_size: FontSize::Px(9.0) }
                            TextColor({colors::TEXT_MUTED})
                        ]
                        --
                        Node {
                            padding: UiRect::axes(px(5), px(1)),
                            border_radius: BorderRadius::all(px(2)),
                        }
                        RemoveUiModifierBtn(mod_idx)
                        Tooltip("Remove Modifier")
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_remove_modifier_press)
                        Children [
                            Text("×")
                            TextFont { font: FontSourceTemplate::Handle(fonts::BOLD), font_size: FontSize::Px(10.5) }
                            TextColor({colors::ERROR_RED})
                            Pickable::IGNORE
                        ]
                    ]
                    --
                    @FeathersTextInputContainer
                    Node {
                        width: percent(100),
                        height: px(23),
                        align_items: AlignItems::Center,
                    }
                    Children [
                        @FeathersTextInput
                        UiModifierValueInput(mod_idx)
                        UiFieldSeed({edit_seed})
                        on(on_ui_modifier_value_changed)
                    ]
                ]
            })
            .id();

        // Structured quick presets for common event & state modifiers
        let presets: &[(&str, &str)] = match m.method.as_str() {
            "onBack" => &[
                ("close()", "{ close() }"),
                ("ui.close", "{ ui.close(()) }"),
                ("Hide UI", "{ story.hideInterface() }"),
            ],
            "onShortcut" => &[
                ("Esc -> close", "(\"Escape\") { close() }"),
                ("RightClick", "(\"MouseRight\") { close() }"),
                ("H -> History", "(\"KeyH\") { ui.open(.history) }"),
            ],
            "onHoverChange" => &[("No-op", "{ h: Bool -> () }")],
            "onChange" => ON_CHANGE_PRESETS,
            "onCommit" => &[
                ("Float", "{ v: Float -> () }"),
                ("String", "{ v: String -> () }"),
            ],
            "after" => &[("close()", "{ close() }"), ("ui.close", "{ ui.close(()) }")],
            _ => &[],
        };
        if !presets.is_empty() {
            let p_row = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        flex_wrap: FlexWrap::Wrap,
                        column_gap: px(3),
                        row_gap: px(3),
                    }
                })
                .id();
            for (plbl, pval) in presets {
                let p_label = (*plbl).to_string();
                let p_val = (*pval).to_string();
                let chip = commands
                    .spawn_scene(bsn! {
                        Node {
                            padding: UiRect::axes(px(5), px(1)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(3)),
                        }
                        BackgroundColor({colors::GRAPH_PORT_BG})
                        BorderColor::all(colors::PANEL_BORDER)
                        QuickModifierPresetChip {
                            modifier_index: {mod_idx},
                            value: {p_val},
                        }
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_quick_modifier_preset_press)
                        Children [
                            Text({p_label})
                            TextFont { font: FontSourceTemplate::Handle(fonts::REGULAR), font_size: FontSize::Px(9.0) }
                            TextColor({colors::TEXT_MUTED})
                            Pickable::IGNORE
                        ]
                    })
                    .id();
                commands.entity(p_row).add_child(chip);
            }
            commands.entity(mod_card).add_child(p_row);
        }

        commands.entity(insp_ent).add_child(mod_card);
    }

    // 2. Categorized `+ ADD MODIFIER` picker
    let add_hdr = spawn_section_title(commands, "+ ADD MODIFIER");
    commands.entity(insp_ent).add_child(add_hdr);

    let cat_row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                column_gap: px(3),
                row_gap: px(3),
            }
        })
        .id();
    for &cat in UiModifierCategory::all() {
        let active = state.modifier_category == cat;
        let lbl = cat.label();
        let btn = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(5), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(3)),
                }
                BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG }})
                BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                SelectModifierCategoryBtn(cat)
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_select_modifier_category_press)
                Children [
                    Text(lbl)
                    TextFont { font: FontSourceTemplate::Handle(fonts::REGULAR), font_size: FontSize::Px(9.5) }
                    TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(cat_row).add_child(btn);
    }
    commands.entity(insp_ent).add_child(cat_row);

    let specs_wrap = commands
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
    for spec in ui_modifier_catalog()
        .iter()
        .filter(|s| s.category == state.modifier_category && !matches!(s.method, "at" | "size"))
    {
        let present = node.modifiers.iter().any(|m| m.method == spec.method);
        let lbl = format!("+ .{}", spec.method);
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(5), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(3)),
                }
                BackgroundColor({if present { colors::ROW_SELECTED_BG } else { colors::TOOLBAR_BG }})
                BorderColor::all(if present { colors::ROW_SELECTED_BORDER } else { colors::PANEL_BORDER })
                AddUiModifierChip({spec.method.to_string()})
                Tooltip({spec.description})
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_add_modifier_chip_press)
                Children [
                    Text({lbl})
                    TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(9.5) }
                    TextColor({if present { colors::TEXT_PRIMARY } else { colors::CALL_CYAN }})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(specs_wrap).add_child(chip);
    }
    commands.entity(insp_ent).add_child(specs_wrap);
}
