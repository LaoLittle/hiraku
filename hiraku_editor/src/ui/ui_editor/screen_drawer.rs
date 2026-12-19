use super::canvas_gestures::on_ui_draft_input_changed;
use super::components::{
    AddEntryParamBtn, AddHelperFnBtn, AddModuleImportBtn, AddStateVarBtn, RemoveEntryParamBtn,
    RemoveOutlineSpanBtn, SetCloseCallbackBtn, ToggleScreenDrawerBtn, UiDraftField, UiDraftInput,
    UiFieldSeed,
};
use super::inspector::spawn_section_title;
use super::state::{UiEditorState, apply_ui_source_edit};
use crate::icons;
use crate::icons::Icon;
use crate::model::EditorProject;
use crate::model::ui_document::{
    add_helper_function, add_module_import, add_module_state_var, remove_entry_param,
    remove_outline_span, set_entry_close_callback, upsert_entry_param,
};
use crate::theme::colors;
use bevy::feathers::constants::fonts;
use bevy::feathers::controls::{FeathersTextInput, FeathersTextInputContainer};
use bevy::picking::cursor::EntityCursor;
use bevy::prelude::*;
use bevy::text::FontSourceTemplate;
use bevy::window::SystemCursorIcon;
use std::ops::Range;

// ---------------------------------------------------------------------------
// Screen Header, State & Helpers Drawer Observers
// ---------------------------------------------------------------------------

pub(super) fn on_toggle_screen_drawer_press(
    mut press: On<PointerPress>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    state.screen_drawer_open = !state.screen_drawer_open;
    state.inspector_dirty = true;
    state.pending_field_seed = true;
    press.propagate(false);
}

pub(super) fn on_set_close_callback_press(
    mut press: On<PointerPress>,
    q_btns: Query<&SetCloseCallbackBtn>,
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
    let updated = set_entry_close_callback(&source, &entry, btn.0.as_deref());
    if updated != source {
        apply_ui_source_edit(&mut project, &mut state, updated);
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
    let chevron = if is_open {
        Icon::ChevronDown
    } else {
        Icon::ChevronRight
    };
    let summary = format!(
        "SCREEN HEADER & STATE ({}v · {}fn)",
        outline.state_vars.len(),
        outline.helpers.len()
    );
    let header_btn = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(5),
                padding: UiRect::axes(px(7), px(5)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({colors::PANEL_HEADER_BG})
            BorderColor::all(if is_open { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
            ToggleScreenDrawerBtn
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_toggle_screen_drawer_press)
            Children [
                @{icons::icon(chevron, 11.5, colors::CALL_CYAN)}
                --
                Text({summary})
                TextFont { font: FontSourceTemplate::Handle(fonts::BOLD), font_size: FontSize::Px(10.0) }
                TextColor({colors::TEXT_PRIMARY})
                Pickable::IGNORE
            ]
        })
        .id();
    commands.entity(insp_ent).add_child(header_btn);

    if !state.screen_drawer_open {
        return;
    }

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
        let sig_title = spawn_section_title(commands, &format!("ENTRY: global fn {}(...)", entry.name));
        commands.entity(card).add_child(sig_title);

        let close_row = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    flex_wrap: FlexWrap::Wrap,
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                    row_gap: px(4),
                }
            })
            .id();
        let close_modes: [(&str, Option<&str>); 4] = [
            ("Non-Modal", None),
            ("Close: Unit", Some("Unit")),
            ("Close: String", Some("String")),
            ("Close: Bool", Some("Bool")),
        ];
        for (lbl, target) in close_modes {
            let active = entry.close_return_type.as_deref() == target;
            let chip = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(5), px(2)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(3)),
                    }
                    BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG }})
                    BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                    SetCloseCallbackBtn({target.map(str::to_string)})
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_set_close_callback_press)
                    Children [
                        Text({lbl})
                        TextFont { font: FontSourceTemplate::Handle(fonts::REGULAR), font_size: FontSize::Px(9.5) }
                        TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(close_row).add_child(chip);
        }
        commands.entity(card).add_child(close_row);

        // Existing params (excluding `close`, which has its own picker above)
        for p in entry.params.iter().filter(|p| p.name != "close") {
            let txt = match &p.ty_raw {
                Some(t) => format!("{}: {t}", p.name),
                None => p.name.clone(),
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
                        RemoveEntryParamBtn({p.name.clone()})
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

        // Add param row
        let add_param_row = spawn_compact_two_draft_add_row(
            commands,
            UiDraftField::ParamName,
            state.draft_param_name.clone(),
            UiDraftField::ParamType,
            state.draft_param_type.clone(),
            "+ Param",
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
        let row =
            spawn_removable_outline_row(commands, format!("{kw} {}{ty}{val}", sv.name), sv.span.clone());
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

    commands.entity(insp_ent).add_child(card);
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

pub(super) fn spawn_compact_two_draft_row(
    commands: &mut Commands,
    f1: UiDraftField,
    s1: String,
    f2: UiDraftField,
    s2: String,
) -> Entity {
    commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                column_gap: px(4),
            }
            Children [
                @FeathersTextInputContainer
                Node {
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_width: px(0),
                    height: px(22),
                    align_items: AlignItems::Center,
                }
                Children [
                    @FeathersTextInput
                    UiDraftInput(f1)
                    UiFieldSeed({s1})
                    on(on_ui_draft_input_changed)
                ]
                --
                @FeathersTextInputContainer
                Node {
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_width: px(0),
                    height: px(22),
                    align_items: AlignItems::Center,
                }
                Children [
                    @FeathersTextInput
                    UiDraftInput(f2)
                    UiFieldSeed({s2})
                    on(on_ui_draft_input_changed)
                ]
            ]
        })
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
            Children [
                @FeathersTextInputContainer
                Node {
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_width: px(0),
                    height: px(22),
                    align_items: AlignItems::Center,
                }
                Children [
                    @FeathersTextInput
                    UiDraftInput(f1)
                    UiFieldSeed({s1})
                    on(on_ui_draft_input_changed)
                ]
                --
                @FeathersTextInputContainer
                Node {
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_width: px(0),
                    height: px(22),
                    align_items: AlignItems::Center,
                }
                Children [
                    @FeathersTextInput
                    UiDraftInput(f2)
                    UiFieldSeed({s2})
                    on(on_ui_draft_input_changed)
                ]
            ]
        })
        .add_child(btn)
        .id();
    (row, btn)
}

pub(super) fn spawn_compact_one_draft_add_row(
    commands: &mut Commands,
    f1: UiDraftField,
    s1: String,
    btn_label: &'static str,
) -> (Entity, Entity) {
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
            Children [
                @FeathersTextInputContainer
                Node {
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_width: px(0),
                    height: px(22),
                    align_items: AlignItems::Center,
                }
                Children [
                    @FeathersTextInput
                    UiDraftInput(f1)
                    UiFieldSeed({s1})
                    on(on_ui_draft_input_changed)
                ]
            ]
        })
        .add_child(btn)
        .id();
    (row, btn)
}
