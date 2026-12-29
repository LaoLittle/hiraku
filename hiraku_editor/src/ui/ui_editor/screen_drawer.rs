use super::canvas_gestures::on_ui_draft_input_changed;
use super::components::{
    AddEntryParamBtn, AddHelperFnBtn, AddModuleImportBtn, AddStateVarBtn, RemoveEntryParamBtn,
    RemoveOutlineSpanBtn, UiDraftField, UiDraftInput,
};
use super::inspector::{init_seeded_input, spawn_section_title};
use super::state::{UiEditorState, apply_ui_source_edit};
use crate::model::EditorProject;
use crate::model::ui_document::{
    add_helper_function, add_module_import, add_module_state_var, parse_modal_record_props_fields,
    remove_entry_param, remove_outline_span, set_entry_close_callback, upsert_entry_param,
};
use crate::theme::colors;
use crate::ui::widgets::{
    SectionToggled, SegmentOption, SegmentSelected, spawn_collapsible_section,
    spawn_segmented_chips,
};
use bevy::feathers::constants::fonts;
use hiraku_petals::{PetalsTextInput, PetalsTextInputContainer};
use bevy::picking::cursor::EntityCursor;
use bevy::prelude::*;
use bevy::text::FontSourceTemplate;
use bevy::window::SystemCursorIcon;
use std::ops::Range;

// ---------------------------------------------------------------------------
// Screen Header, State & Helpers Drawer Observers
// ---------------------------------------------------------------------------

const CLOSE_MODE_NONE: &str = "__none__";

pub(super) fn on_screen_drawer_toggled(
    ev: On<SectionToggled>,
    mut state: ResMut<UiEditorState>,
) {
    state.screen_drawer_open = ev.expanded;
}

pub(super) fn on_close_callback_selected(
    ev: On<SegmentSelected>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(entry) = state.model.outline.active_entry().cloned() else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let target = (ev.selected_id != CLOSE_MODE_NONE).then_some(ev.selected_id.as_str());
    let updated = set_entry_close_callback(&source, &entry, target);
    if updated != source {
        state.screen_status_msg = None;
        apply_ui_source_edit(&mut project, &mut state, updated);
    } else if target.is_some()
        && entry.modal_context_param_span.is_none()
        && !entry.params.is_empty()
    {
        state.screen_status_msg = Some(
            "Cannot auto-convert parameters used in body or with defaults/untyped; migrate them to modal.props manually.".into(),
        );
        state.inspector_dirty = true;
    }
}

pub(super) fn on_remove_entry_param_press(
    mut press: On<PointerPress>,
    q_btns: Query<&RemoveEntryParamBtn>,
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
    let Some(entry) = state.model.outline.active_entry().cloned() else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let updated = remove_entry_param(&source, &entry, &btn.0);
    if updated != source {
        apply_ui_source_edit(&mut project, &mut state, updated);
    }
}

pub(super) fn on_add_entry_param_press(
    mut press: On<PointerPress>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    press.propagate(false);
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(entry) = state.model.outline.active_entry().cloned() else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let name = state.draft_param_name.trim().to_string();
    let ty = state.draft_param_type.trim().to_string();
    if name.is_empty() {
        return;
    }
    let updated = upsert_entry_param(&source, &entry, &name, &ty);
    if updated != source {
        state.draft_param_name.clear();
        apply_ui_source_edit(&mut project, &mut state, updated);
    }
}

pub(super) fn on_remove_outline_span_press(
    mut press: On<PointerPress>,
    q_btns: Query<&RemoveOutlineSpanBtn>,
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
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let updated = remove_outline_span(&source, btn.0.clone());
    if updated != source {
        apply_ui_source_edit(&mut project, &mut state, updated);
    }
}

pub(super) fn on_add_module_import_press(
    mut press: On<PointerPress>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    press.propagate(false);
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let names = state.draft_import_names.trim().to_string();
    let module_ref = state.draft_import_module.trim().to_string();
    if module_ref.is_empty() {
        return;
    }
    let updated = add_module_import(&source, &state.model.outline, &names, &module_ref);
    if updated != source {
        state.draft_import_names.clear();
        apply_ui_source_edit(&mut project, &mut state, updated);
    }
}

pub(super) fn on_add_state_var_press(
    mut press: On<PointerPress>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    press.propagate(false);
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let name = state.draft_var_name.trim().to_string();
    let ty = state.draft_var_type.trim().to_string();
    let init = state.draft_var_init.trim().to_string();
    if name.is_empty() {
        return;
    }
    let updated = add_module_state_var(
        &source,
        &state.model.outline,
        true,
        true,
        &name,
        (!ty.is_empty()).then_some(ty.as_str()),
        if init.is_empty() { "0" } else { &init },
    );
    if updated != source {
        state.draft_var_name.clear();
        apply_ui_source_edit(&mut project, &mut state, updated);
    }
}

pub(super) fn on_add_helper_fn_press(
    mut press: On<PointerPress>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    press.propagate(false);
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let name = state.draft_helper_name.trim().to_string();
    let params = state.draft_helper_params.trim().to_string();
    let ret = state.draft_helper_ret.trim().to_string();
    let body = state.draft_helper_body.trim().to_string();
    if name.is_empty() {
        return;
    }
    let updated = add_helper_function(
        &source,
        &state.model.outline,
        false,
        &name,
        &params,
        &ret,
        &body,
    );
    if updated != source {
        state.draft_helper_name.clear();
        apply_ui_source_edit(&mut project, &mut state, updated);
    }
}

pub(super) fn spawn_screen_outline_drawer(
    commands: &mut Commands,
    insp_ent: Entity,
    state: &UiEditorState,
) {
    let outline = &state.model.outline;
    let is_open = state.screen_drawer_open;
    let summary = format!(
        "SCREEN HEADER & STATE ({}v · {}fn)",
        outline.state_vars.len(),
        outline.helpers.len()
    );

    let drawer_host = commands
        .spawn(Node {
            width: percent(100),
            display: Display::Flex,
            flex_direction: FlexDirection::Column,
            ..default()
        })
        .id();
    commands.entity(insp_ent).add_child(drawer_host);

    let card = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                row_gap: px(6),
                padding: UiRect::all(px(7)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({colors::GRAPH_BG})
            BorderColor::all(colors::PANEL_BORDER)
        })
        .id();

    // 1. Entry Point Signature & Close Callback
    if let Some(entry) = outline.active_entry() {
        let sig_label = if let Some(ret_ty) = entry.close_return_type.as_deref() {
            let modal_name = entry
                .modal_param_name
                .as_deref()
                .filter(|n| *n != "close")
                .unwrap_or("modal");
            let props_ty = entry
                .modal_props_type
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Unit");
            format!(
                "ENTRY: @:context({modal_name}: Modal<{props_ty}, {ret_ty}>) global fn {}()",
                entry.name
            )
        } else {
            format!("ENTRY: global fn {}(...)", entry.name)
        };
        let sig_title = spawn_section_title(commands, &sig_label);
        commands.entity(card).add_child(sig_title);

        let close_host = commands
            .spawn(Node {
                width: percent(100),
                display: Display::Flex,
                ..default()
            })
            .id();
        commands.entity(card).add_child(close_host);
        let selected_close = entry
            .close_return_type
            .clone()
            .unwrap_or_else(|| CLOSE_MODE_NONE.to_string());
        let close_options = vec![
            SegmentOption {
                id: CLOSE_MODE_NONE.into(),
                label: "Non-Modal".into(),
                ..default()
            },
            SegmentOption {
                id: "Unit".into(),
                label: "Close: Unit".into(),
                ..default()
            },
            SegmentOption {
                id: "String".into(),
                label: "Close: String".into(),
                ..default()
            },
            SegmentOption {
                id: "Bool".into(),
                label: "Close: Bool".into(),
                ..default()
            },
        ];
        commands.queue(move |world: &mut World| {
            if world.get_entity(close_host).is_ok() {
                let group =
                    spawn_segmented_chips(world, close_host, &selected_close, &close_options);
                world.entity_mut(group).observe(on_close_callback_selected);
            }
        });

        // Existing params (or modal `P` prop fields inside `Modal<P, R>`).
        let is_modal_entry = entry.close_return_type.is_some();
        let display_params: Vec<(String, String)> = if is_modal_entry {
            match entry.modal_props_type.as_deref().map(str::trim) {
                None | Some("") | Some("Unit") | Some("()") => Vec::new(),
                Some(raw_p) => {
                    if let Some(fields) = parse_modal_record_props_fields(raw_p) {
                        fields
                    } else {
                        vec![("props".to_string(), raw_p.to_string())]
                    }
                }
            }
        } else {
            entry
                .params
                .iter()
                .filter(|p| p.name != "modal" && p.name != "close")
                .map(|p| (p.name.clone(), p.ty_raw.clone().unwrap_or_default()))
                .collect()
        };

        for (pname, pty) in display_params {
            let txt = if pty.is_empty() {
                pname.clone()
            } else {
                format!("{pname}: {pty}")
            };
            let row = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::SpaceBetween,
                        padding: UiRect::axes(px(5), px(2)),
                        border_radius: BorderRadius::all(px(3)),
                    }
                    BackgroundColor({colors::GRAPH_PORT_BG})
                    Children [
                        Text({txt})
                        TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(10.0) }
                        TextColor({colors::TEXT_PRIMARY})
                        --
                        Node {
                            padding: UiRect::axes(px(4), px(1)),
                            border_radius: BorderRadius::all(px(2)),
                        }
                        RemoveEntryParamBtn({pname})
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_remove_entry_param_press)
                        Children [
                            Text("×")
                            TextFont { font: FontSourceTemplate::Handle(fonts::BOLD), font_size: FontSize::Px(10.5) }
                            TextColor({colors::ERROR_RED})
                            Pickable::IGNORE
                        ]
                    ]
                })
                .id();
            commands.entity(card).add_child(row);
        }

        // Add param / modal prop row
        let add_param_row = spawn_compact_two_draft_add_row(
            commands,
            UiDraftField::ParamName,
            state.draft_param_name.clone(),
            UiDraftField::ParamType,
            state.draft_param_type.clone(),
            if is_modal_entry { "+ Prop" } else { "+ Param" },
        );
        commands
            .entity(add_param_row.1)
            .insert(AddEntryParamBtn)
            .observe(on_add_entry_param_press);
        commands.entity(card).add_child(add_param_row.0);
    }

    // 2. Module Imports (`@module`)
    let imp_hdr = spawn_section_title(commands, &format!("IMPORTS ({})", outline.imports.len()));
    commands.entity(card).add_child(imp_hdr);
    for imp in &outline.imports {
        let lbl = format!("let .{{ {} }} = {}", imp.names.join(", "), imp.module_raw);
        let row = spawn_removable_outline_row(commands, lbl, imp.span.clone());
        commands.entity(card).add_child(row);
    }
    let add_imp_row = spawn_compact_two_draft_add_row(
        commands,
        UiDraftField::ImportNames,
        state.draft_import_names.clone(),
        UiDraftField::ImportModule,
        state.draft_import_module.clone(),
        "+ Import",
    );
    commands
        .entity(add_imp_row.1)
        .insert(AddModuleImportBtn)
        .observe(on_add_module_import_press);
    commands.entity(card).add_child(add_imp_row.0);

    // 3. Module State (`global var`)
    let var_hdr = spawn_section_title(
        commands,
        &format!("STATE VARS ({})", outline.state_vars.len()),
    );
    commands.entity(card).add_child(var_hdr);
    for sv in &outline.state_vars {
        let kw = match (sv.is_global, sv.mutable) {
            (true, true) => "global var",
            (true, false) => "global let",
            (false, true) => "var",
            (false, false) => "let",
        };
        let ty = sv
            .ty_raw
            .as_deref()
            .map(|t| format!(": {t}"))
            .unwrap_or_default();
        let val = sv
            .value_raw
            .as_deref()
            .map(|v| format!(" = {v}"))
            .unwrap_or_default();
        let row = spawn_removable_outline_row(
            commands,
            format!("{kw} {}{ty}{val}", sv.name),
            sv.span.clone(),
        );
        commands.entity(card).add_child(row);
    }
    let var_name_type = spawn_compact_two_draft_row(
        commands,
        UiDraftField::VarName,
        state.draft_var_name.clone(),
        UiDraftField::VarType,
        state.draft_var_type.clone(),
    );
    let var_init_add = spawn_compact_one_draft_add_row(
        commands,
        UiDraftField::VarInit,
        state.draft_var_init.clone(),
        "+ Global Var",
    );
    commands
        .entity(var_init_add.1)
        .insert(AddStateVarBtn)
        .observe(on_add_state_var_press);
    commands
        .entity(card)
        .add_children(&[var_name_type, var_init_add.0]);

    // 4. Helper Functions (`fn`)
    let fn_hdr = spawn_section_title(commands, &format!("HELPERS ({})", outline.helpers.len()));
    commands.entity(card).add_child(fn_hdr);
    for hf in &outline.helpers {
        let ps = hf
            .params
            .iter()
            .map(|p| match &p.ty_raw {
                Some(t) => format!("{}: {t}", p.name),
                None => p.name.clone(),
            })
            .collect::<Vec<_>>()
            .join(", ");
        let ret = hf
            .return_type_raw
            .as_deref()
            .map(|r| format!(" -> {r}"))
            .unwrap_or_default();
        let prefix = if hf.exported { "global fn" } else { "fn" };
        let row = spawn_removable_outline_row(
            commands,
            format!("{prefix} {}({ps}){ret}", hf.name),
            hf.span.clone(),
        );
        commands.entity(card).add_child(row);
    }
    let fn_name_params = spawn_compact_two_draft_row(
        commands,
        UiDraftField::HelperName,
        state.draft_helper_name.clone(),
        UiDraftField::HelperParams,
        state.draft_helper_params.clone(),
    );
    let fn_ret_body = spawn_compact_two_draft_add_row(
        commands,
        UiDraftField::HelperRet,
        state.draft_helper_ret.clone(),
        UiDraftField::HelperBody,
        state.draft_helper_body.clone(),
        "+ Helper Fn",
    );
    commands
        .entity(fn_ret_body.1)
        .insert(AddHelperFnBtn)
        .observe(on_add_helper_fn_press);
    commands
        .entity(card)
        .add_children(&[fn_name_params, fn_ret_body.0]);

    commands.queue(move |world: &mut World| {
        if world.get_entity(drawer_host).is_ok() && world.get_entity(card).is_ok() {
            let parts = spawn_collapsible_section(
                world,
                drawer_host,
                "ui_screen_drawer",
                &summary,
                is_open,
            );
            world.entity_mut(parts.root).observe(on_screen_drawer_toggled);
            world.entity_mut(parts.body).add_child(card);
        }
    });
}

pub(super) fn spawn_removable_outline_row(
    commands: &mut Commands,
    label: String,
    span: Range<usize>,
) -> Entity {
    commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                padding: UiRect::axes(px(5), px(2)),
                border_radius: BorderRadius::all(px(3)),
                overflow: Overflow::clip(),
            }
            BackgroundColor({colors::GRAPH_PORT_BG})
            Children [
                Text({label})
                TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(9.5) }
                TextColor({colors::TEXT_PRIMARY})
                TextLayout { linebreak: LineBreak::NoWrap }
                --
                Node {
                    padding: UiRect::axes(px(4), px(1)),
                    border_radius: BorderRadius::all(px(2)),
                }
                RemoveOutlineSpanBtn({span})
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_remove_outline_span_press)
                Children [
                    Text("×")
                    TextFont { font: FontSourceTemplate::Handle(fonts::BOLD), font_size: FontSize::Px(10.5) }
                    TextColor({colors::ERROR_RED})
                    Pickable::IGNORE
                ]
            ]
        })
        .id()
}

fn spawn_draft_box(commands: &mut Commands, field: UiDraftField, seed: String) -> Entity {
    let box_ent = commands
        .spawn_scene(bsn! {
            @PetalsTextInputContainer
            Node {
                flex_grow: 1.0,
                flex_basis: px(0),
                min_width: px(0),
                height: px(22),
                align_items: AlignItems::Center,
            }
            Children [
                @PetalsTextInput
                UiDraftInput(field)
                on(on_ui_draft_input_changed)
            ]
        })
        .id();
    init_seeded_input(commands, box_ent, seed);
    box_ent
}

pub(super) fn spawn_compact_two_draft_row(
    commands: &mut Commands,
    f1: UiDraftField,
    s1: String,
    f2: UiDraftField,
    s2: String,
) -> Entity {
    let b1 = spawn_draft_box(commands, f1, s1);
    let b2 = spawn_draft_box(commands, f2, s2);
    commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                column_gap: px(4),
            }
        })
        .add_children(&[b1, b2])
        .id()
}

pub(super) fn spawn_compact_two_draft_add_row(
    commands: &mut Commands,
    f1: UiDraftField,
    s1: String,
    f2: UiDraftField,
    s2: String,
    btn_label: &'static str,
) -> (Entity, Entity) {
    let b1 = spawn_draft_box(commands, f1, s1);
    let b2 = spawn_draft_box(commands, f2, s2);
    let btn = commands
        .spawn_scene(bsn! {
            Node {
                padding: UiRect::axes(px(6), px(3)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(3)),
                flex_shrink: 0.0,
            }
            BackgroundColor({colors::TOOLBAR_BG})
            BorderColor::all(colors::PANEL_BORDER)
            EntityCursor::System(SystemCursorIcon::Pointer)
            Children [
                Text(btn_label)
                TextFont { font: FontSourceTemplate::Handle(fonts::REGULAR), font_size: FontSize::Px(9.5) }
                TextColor({colors::CALL_CYAN})
                Pickable::IGNORE
            ]
        })
        .id();
    let row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(4),
            }
        })
        .add_children(&[b1, b2, btn])
        .id();
    (row, btn)
}

pub(super) fn spawn_compact_one_draft_add_row(
    commands: &mut Commands,
    f1: UiDraftField,
    s1: String,
    btn_label: &'static str,
) -> (Entity, Entity) {
    let b1 = spawn_draft_box(commands, f1, s1);
    let btn = commands
        .spawn_scene(bsn! {
            Node {
                padding: UiRect::axes(px(6), px(3)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(3)),
                flex_shrink: 0.0,
            }
            BackgroundColor({colors::TOOLBAR_BG})
            BorderColor::all(colors::PANEL_BORDER)
            EntityCursor::System(SystemCursorIcon::Pointer)
            Children [
                Text(btn_label)
                TextFont { font: FontSourceTemplate::Handle(fonts::REGULAR), font_size: FontSize::Px(9.5) }
                TextColor({colors::CALL_CYAN})
                Pickable::IGNORE
            ]
        })
        .id();
    let row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(4),
            }
        })
        .add_children(&[b1, btn])
        .id();
    (row, btn)
}
