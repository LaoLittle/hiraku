use super::canvas_gestures::on_ui_draft_input_changed;
use super::components::{
    CreateCustomUiScreenBtn, CreateUiTemplateBtn, DeleteUiScreenBtn, DuplicateUiScreenBtn,
    InsertUiWidgetBtn, PreviewStateChip, RenameUiScreenBtn, SelectUiDocChip, SelectUiEntryChip,
    SelectUiWidgetRow, UiCanvasResizeHandle, UiCanvasWidgetBox, UiDraftField, UiDraftInput,
    UiLeftBody, UiScreensListScrollArea,
};
use super::inspector::{init_seeded_input, spawn_section_title};
use super::rebuild::widget_icon_and_color;
use super::state::{
    ActiveUiDrag, UiDragKind, UiEditorState, apply_ui_source_edit, collect_ui_doc_paths,
    normalize_custom_ui_path, title_from_ui_path,
};
use crate::icons;
use crate::layout::Tooltip;
use crate::model::EditorProject;
use crate::model::ui_document::{
    UiScreenTemplate, custom_ui_screen_starter, delete_widget_node, insert_widget_into_container,
    move_widget_sibling_with_env, ui_screen_template,
};
use crate::theme::colors;
use crate::ui::multi_window::{DetachablePanel, PanelWindowQuery};
use bevy::feathers::constants::fonts;
use hiraku_petals::{PetalsTextInput, PetalsTextInputContainer};
use bevy::picking::cursor::EntityCursor;
use bevy::prelude::*;
use bevy::text::FontSourceTemplate;
use bevy::ui_widgets::Activate;
use bevy::window::SystemCursorIcon;

// ---------------------------------------------------------------------------
// Button & Pointer Observers
// ---------------------------------------------------------------------------

pub(super) fn on_select_preview_state_press(
    mut press: On<PointerPress>,
    q_chips: Query<&PreviewStateChip>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(chip) = q_chips.get(press.event_target()) {
        state.preview_state = chip.0;
        state.canvas_dirty = true;
        press.propagate(false);
    }
}

pub(super) fn on_select_ui_doc_press(
    mut press: On<PointerPress>,
    q_chips: Query<&SelectUiDocChip>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(chip) = q_chips.get(press.event_target()) {
        state.active_doc = Some(chip.0.clone());
        state.active_entry = None;
        state.selected_widget = None;
        state.screen_status_msg = None;
        state.last_doc_source_hash = 0;
        state.left_dirty = true;
        state.canvas_dirty = true;
        state.inspector_dirty = true;
        state.pending_code_seed = true;
        state.pending_field_seed = true;
        press.propagate(false);
    }
}

pub(super) fn on_select_ui_entry_press(
    mut press: On<PointerPress>,
    q_chips: Query<&SelectUiEntryChip>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(chip) = q_chips.get(press.event_target()) {
        state.active_entry = Some(chip.0.clone());
        state.selected_widget = None;
        state.left_dirty = true;
        state.canvas_dirty = true;
        state.inspector_dirty = true;
        state.pending_field_seed = true;
        press.propagate(false);
    }
}

pub(super) fn on_create_custom_screen_press(
    mut press: On<PointerPress>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    press.propagate(false);
    let base = normalize_custom_ui_path(&state.custom_screen_name);
    let mut path = base.clone();
    let mut idx = 2usize;
    while project.documents.contains_key(&path) {
        let stem = base.strip_suffix(".hks").unwrap_or("ui/custom_screen");
        path = format!("{stem}_{idx}.hks");
        idx += 1;
    }
    let title = title_from_ui_path(&path);
    let starter = custom_ui_screen_starter(
        if title.is_empty() { "Screen" } else { &title },
        project.canvas_size,
    );
    match project.create_script_named(&path, Some(starter)) {
        Ok(created) => {
            state.custom_screen_name.clear();
            state.screen_status_msg = Some(format!("Created {created}"));
            state.active_doc = Some(created);
            state.active_entry = None;
            state.selected_widget = None;
            state.last_doc_source_hash = 0;
            state.left_dirty = true;
            state.canvas_dirty = true;
            state.inspector_dirty = true;
            state.pending_code_seed = true;
            state.pending_field_seed = true;
        }
        Err(err) => {
            state.screen_status_msg = Some(err);
            state.left_dirty = true;
        }
    }
}

pub(super) fn on_rename_ui_screen_press(
    mut press: On<PointerPress>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    press.propagate(false);
    let Some(active) = state.active_doc.clone() else {
        return;
    };
    let raw = state.custom_screen_name.trim().to_string();
    if raw.is_empty() {
        let cur_stem = active
            .strip_prefix("ui/")
            .unwrap_or(&active)
            .strip_suffix(".hks")
            .unwrap_or(&active)
            .to_string();
        state.custom_screen_name = cur_stem;
        state.screen_status_msg = Some("Edit name above, then click Rename".to_string());
        state.left_dirty = true;
        state.pending_field_seed = true;
        return;
    }
    let target = if raw.contains('/') {
        normalize_custom_ui_path(&raw)
    } else {
        raw
    };
    match project.rename_script(&active, &target) {
        Ok(renamed) => {
            state.custom_screen_name.clear();
            state.screen_status_msg = Some(format!("Renamed -> {renamed}"));
            state.active_doc = Some(renamed);
            state.last_doc_source_hash = 0;
            state.left_dirty = true;
            state.canvas_dirty = true;
            state.inspector_dirty = true;
            state.pending_code_seed = true;
            state.pending_field_seed = true;
        }
        Err(err) => {
            state.screen_status_msg = Some(err);
            state.left_dirty = true;
        }
    }
}

pub(super) fn on_duplicate_ui_screen_press(
    mut press: On<PointerPress>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    press.propagate(false);
    let Some(active) = state.active_doc.clone() else {
        return;
    };
    let Some(source) = project.documents.get(&active).map(|d| d.source.clone()) else {
        return;
    };
    let stem = active.strip_suffix(".hks").unwrap_or("ui/screen");
    let mut path = format!("{stem}_copy.hks");
    let mut idx = 2usize;
    while project.documents.contains_key(&path) {
        path = format!("{stem}_copy_{idx}.hks");
        idx += 1;
    }
    match project.create_script_named(&path, Some(source)) {
        Ok(created) => {
            state.screen_status_msg = Some(format!("Duplicated -> {created}"));
            state.active_doc = Some(created);
            state.selected_widget = None;
            state.last_doc_source_hash = 0;
            state.left_dirty = true;
            state.canvas_dirty = true;
            state.inspector_dirty = true;
            state.pending_code_seed = true;
            state.pending_field_seed = true;
        }
        Err(err) => {
            state.screen_status_msg = Some(err);
            state.left_dirty = true;
        }
    }
}

pub(super) fn on_delete_ui_screen_press(
    mut press: On<PointerPress>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    press.propagate(false);
    let Some(active) = state.active_doc.clone() else {
        return;
    };
    if project.delete_script(&active) {
        state.screen_status_msg = Some(format!("Deleted {active}"));
        state.active_doc = None;
        state.active_entry = None;
        state.selected_widget = None;
        state.last_doc_source_hash = 0;
        state.left_dirty = true;
        state.canvas_dirty = true;
        state.inspector_dirty = true;
    }
}

pub(super) fn on_create_ui_template_press(
    mut press: On<PointerPress>,
    q_btns: Query<&CreateUiTemplateBtn>,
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
    let base = btn.0.default_path();
    let mut path = base.to_string();
    let mut idx = 2usize;
    while project.documents.contains_key(&path) {
        let stem = base.strip_suffix(".hks").unwrap_or("ui/screen");
        path = format!("{stem}_{idx}.hks");
        idx += 1;
    }
    let template_src = ui_screen_template(btn.0, project.canvas_size);
    if let Ok(created) = project.create_script_named(&path, Some(template_src)) {
        state.active_doc = Some(created);
        state.active_entry = None;
        state.selected_widget = None;
        state.screen_status_msg = None;
        state.last_doc_source_hash = 0;
        state.left_dirty = true;
        state.canvas_dirty = true;
        state.inspector_dirty = true;
        state.pending_code_seed = true;
        state.pending_field_seed = true;
    }
}

pub(super) fn on_select_widget_row_press(
    mut press: On<PointerPress>,
    q_rows: Query<&SelectUiWidgetRow>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(row) = q_rows.get(press.event_target()) {
        state.selected_widget = Some(row.0);
        state.left_dirty = true;
        state.canvas_dirty = true;
        state.inspector_dirty = true;
        state.pending_field_seed = true;
        press.propagate(false);
    }
}

pub(super) fn on_canvas_widget_press(
    mut press: On<PointerPress>,
    q_boxes: Query<&UiCanvasWidgetBox>,
    panel_win: PanelWindowQuery,
    project: Res<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(wbox) = q_boxes.get(press.event_target()) else {
        return;
    };
    press.propagate(false);
    if state.selected_widget != Some(wbox.0) {
        state.selected_widget = Some(wbox.0);
        state.left_dirty = true;
        state.canvas_dirty = true;
        state.inspector_dirty = true;
        state.pending_field_seed = true;
    }

    if let Some(doc_path) = state.active_doc.clone()
        && let Some(doc) = project.documents.get(&doc_path)
        && let Some(node) = state.model.node(wbox.0).cloned()
        && !node.is_root_widget()
        && !node.kind.is_control_flow()
        && (node.effective_owners.position.is_some() || node.is_flow_child(&state.model))
        && let Some(cursor) = panel_win.cursor(DetachablePanel::UiEditor)
    {
        let is_flow_child = node.is_flow_child(&state.model);
        let entry_name = state
            .active_entry
            .clone()
            .or_else(|| state.model.outline.active_entry_name.clone());
        let weighted_axis = crate::model::ui_document::weighted_main_axis(&state.model, &node);
        state.drag = Some(ActiveUiDrag {
            doc_path,
            source_generation: doc.source_generation,
            source_hash: super::state::quick_hash(&doc.source),
            widget_id: wbox.0,
            kind: UiDragKind::Move,
            is_flow_child,
            entry_name,
            callee_name: node.callee_name.clone(),
            invocation_span: node.invocation_span.clone(),
            weighted_axis,
            layout_snapshot: state.model.clone(),
            start_cursor: cursor,
            start_rect: node.resolved_rect,
            current_rect: node.resolved_rect,
        });
    }
}

pub(super) fn on_canvas_resize_press(
    mut press: On<PointerPress>,
    q_handles: Query<&UiCanvasResizeHandle>,
    panel_win: PanelWindowQuery,
    project: Res<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(handle) = q_handles.get(press.event_target()) else {
        return;
    };
    press.propagate(false);
    if let Some(doc_path) = state.active_doc.clone()
        && let Some(doc) = project.documents.get(&doc_path)
        && let Some(node) = state.model.node(handle.0).cloned()
        && !node.kind.is_control_flow()
        && let Some(cursor) = panel_win.cursor(DetachablePanel::UiEditor)
    {
        let is_flow_child = node.is_flow_child(&state.model);
        let entry_name = state
            .active_entry
            .clone()
            .or_else(|| state.model.outline.active_entry_name.clone());
        let weighted_axis = crate::model::ui_document::weighted_main_axis(&state.model, &node);
        state.drag = Some(ActiveUiDrag {
            doc_path,
            source_generation: doc.source_generation,
            source_hash: super::state::quick_hash(&doc.source),
            widget_id: handle.0,
            kind: UiDragKind::Resize,
            is_flow_child,
            entry_name,
            callee_name: node.callee_name.clone(),
            invocation_span: node.invocation_span.clone(),
            weighted_axis,
            layout_snapshot: state.model.clone(),
            start_cursor: cursor,
            start_rect: node.resolved_rect,
            current_rect: node.resolved_rect,
        });
    }
}

pub(super) fn on_insert_widget_clicked(
    act: On<Activate>,
    q_btns: Query<&InsertUiWidgetBtn>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    let Ok(btn) = q_btns.get(act.event_target()) else {
        return;
    };
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let target_container = state
        .selected_widget
        .and_then(|id| state.model.node(id))
        .and_then(|n| {
            if n.kind.is_container() && n.block_span.is_some() {
                Some(n)
            } else {
                n.parent_id.and_then(|pid| state.model.node(pid))
            }
        })
        .or_else(|| {
            state
                .model
                .root_container_id()
                .and_then(|id| state.model.node(id))
        });
    let target_container_id = target_container.map(|n| n.id);
    let old_node_count = state.model.nodes.len();
    let default_tex = project.assets.default_background_id();
    let updated = insert_widget_into_container(
        &source,
        target_container,
        btn.0,
        project.canvas_size,
        default_tex.as_deref(),
    );
    if updated != source {
        apply_ui_source_edit(&mut project, &mut state, updated);
        let new_id = target_container_id
            .and_then(|cid| state.model.node(cid))
            .and_then(|c| c.children.last().copied())
            .or_else(|| (state.model.nodes.len() > old_node_count).then_some(old_node_count));
        if let Some(id) = new_id {
            state.selected_widget = Some(id);
        }
    }
}

pub(super) fn on_bind_ui_screen_to_startup(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let stem = path
        .rsplit('/')
        .next()
        .unwrap_or(&path)
        .strip_suffix(".hks")
        .unwrap_or("title")
        .to_ascii_lowercase();
    let role = if stem == "dialogue" || stem.starts_with("dialogue_") {
        "dialogue"
    } else if stem == "choice" || stem.starts_with("choice_") {
        "choice"
    } else if stem == "history" || stem.starts_with("history_") {
        "history"
    } else if stem == "save" || stem.starts_with("save_") {
        "save"
    } else if stem == "load" || stem.starts_with("load_") {
        "load"
    } else if stem == "settings" || stem.starts_with("settings_") {
        "settings"
    } else if stem == "menu" || stem.starts_with("menu_") {
        "menu"
    } else if stem == "gallery" || stem.starts_with("gallery_") {
        "gallery"
    } else if stem == "book" || stem.starts_with("book_") {
        "book"
    } else if stem == "loading" || stem.starts_with("loading_") {
        "loading"
    } else {
        "title"
    };
    let entry_name = state
        .active_entry
        .as_deref()
        .or(state.model.outline.active_entry_name.as_deref());
    let ok = project.bind_ui_screen_entry_in_startup(&path, entry_name, role);
    state.screen_status_msg = Some(if ok {
        format!("Bound `{}` to `roles.{role}` in startup.hks", entry_name.unwrap_or("view"))
    } else {
        format!(
            "Cannot bind `{}` to `roles.{role}`: incompatible component signature (see Log)",
            entry_name.unwrap_or("view")
        )
    });
    state.left_dirty = true;
}

pub(super) fn on_move_widget_up(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    move_selected_ui_widget(&mut project, &mut state, true);
}

pub(super) fn on_move_widget_down(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    move_selected_ui_widget(&mut project, &mut state, false);
}

pub(super) fn move_selected_ui_widget(
    project: &mut EditorProject,
    state: &mut UiEditorState,
    move_up: bool,
) {
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(sel_id) = state.selected_widget else {
        return;
    };
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let env = state.build_preview_environment(project, &source);
    if let Some((updated, next_sel)) =
        move_widget_sibling_with_env(&source, &state.model, sel_id, move_up, &env)
        && updated != source
    {
        state.selected_widget = Some(next_sel);
        apply_ui_source_edit(project, state, updated);
    }
}

pub(super) fn on_delete_selected_widget(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let Some(sel_id) = state.selected_widget else {
        return;
    };
    let Some(node) = state.model.node(sel_id).cloned() else {
        return;
    };
    if node.is_root_widget() {
        return;
    }
    let Some(source) = project.documents.get(&path).map(|d| d.source.clone()) else {
        return;
    };
    let updated = delete_widget_node(&source, &node);
    if updated != source {
        state.selected_widget = node.parent_id;
        apply_ui_source_edit(&mut project, &mut state, updated);
    }
}

pub(super) fn rebuild_left_pane(
    commands: &mut Commands,
    project: &EditorProject,
    state: &UiEditorState,
    q_left_body: &Query<Entity, With<UiLeftBody>>,
) {
    let Ok(left_ent) = q_left_body.single() else {
        return;
    };
    commands.entity(left_ent).despawn_children();
    let ui_docs = collect_ui_doc_paths(project);

    // Section: CUSTOM UI SCREEN BAR
    let custom_hdr = spawn_section_title(commands, "CUSTOM UI SCREEN");
    commands.entity(left_ent).add_child(custom_hdr);

    let custom_name_seed = state.custom_screen_name.clone();
    let name_input_box = commands
        .spawn_scene(bsn! {
            @PetalsTextInputContainer
            Node {
                flex_grow: 1.0,
                flex_basis: px(0),
                min_width: px(0),
                height: px(24),
                align_items: AlignItems::Center,
            }
            Children [
                @PetalsTextInput
                UiDraftInput(UiDraftField::CustomScreenName)
                on(on_ui_draft_input_changed)
            ]
        })
        .id();
    init_seeded_input(commands, name_input_box, custom_name_seed);
    let add_screen_btn = commands
        .spawn_scene(bsn! {
            Node {
                padding: UiRect::axes(px(7), px(4)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({colors::TAB_ACTIVE_BG})
            BorderColor::all(colors::TAB_ACTIVE_BORDER)
            CreateCustomUiScreenBtn
            Tooltip("Create Custom UI Screen under ui/<name>.hks")
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_create_custom_screen_press)
            Children [
                Text("+ Screen")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(10.0),
                }
                TextColor({colors::TEXT_PRIMARY})
                Pickable::IGNORE
            ]
        })
        .id();
    let custom_bar = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(4),
            }
        })
        .add_children(&[name_input_box, add_screen_btn])
        .id();
    commands.entity(left_ent).add_child(custom_bar);

    // Rename / Duplicate / Delete active screen controls
    if state.active_doc.is_some() {
        let actions_row = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                }
                Children [
                    Node {
                        padding: UiRect::axes(px(6), px(2)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(3)),
                    }
                    BackgroundColor({colors::GRAPH_PORT_BG})
                    BorderColor::all(colors::PANEL_BORDER)
                    RenameUiScreenBtn
                    Tooltip("Rename Active UI Screen using input above")
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_rename_ui_screen_press)
                    Children [
                        Text("Rename")
                        TextFont { font: FontSourceTemplate::Handle(fonts::REGULAR), font_size: FontSize::Px(9.5) }
                        TextColor({colors::TEXT_PRIMARY})
                        Pickable::IGNORE
                    ]
                    --
                    Node {
                        padding: UiRect::axes(px(6), px(2)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(3)),
                    }
                    BackgroundColor({colors::GRAPH_PORT_BG})
                    BorderColor::all(colors::PANEL_BORDER)
                    DuplicateUiScreenBtn
                    Tooltip("Duplicate Active UI Screen")
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_duplicate_ui_screen_press)
                    Children [
                        Text("Duplicate")
                        TextFont { font: FontSourceTemplate::Handle(fonts::REGULAR), font_size: FontSize::Px(9.5) }
                        TextColor({colors::TEXT_PRIMARY})
                        Pickable::IGNORE
                    ]
                    --
                    Node {
                        padding: UiRect::axes(px(6), px(2)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(3)),
                    }
                    BackgroundColor({Color::srgba(0.35, 0.12, 0.14, 0.55)})
                    BorderColor::all(colors::ERROR_RED.with_alpha(0.45))
                    DeleteUiScreenBtn
                    Tooltip("Delete Active UI Screen")
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_delete_ui_screen_press)
                    Children [
                        Text("Delete")
                        TextFont { font: FontSourceTemplate::Handle(fonts::REGULAR), font_size: FontSize::Px(9.5) }
                        TextColor({colors::ERROR_RED})
                        Pickable::IGNORE
                    ]
                ]
            })
            .id();
        commands.entity(left_ent).add_child(actions_row);
    }

    if let Some(msg) = &state.screen_status_msg {
        let msg_text = msg.clone();
        let status_ent = commands
            .spawn_scene(bsn! {
                Text({msg_text})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::MONO),
                    font_size: FontSize::Px(9.5),
                }
                TextColor({colors::CALL_CYAN})
            })
            .id();
        commands.entity(left_ent).add_child(status_ent);
    }

    // Section: UI SCREENS
    let header_screens = spawn_section_title(commands, &format!("UI SCREENS ({})", ui_docs.len()));
    commands.entity(left_ent).add_child(header_screens);

    let screens_wrap = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                max_height: px(136),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                align_content: AlignContent::FlexStart,
                column_gap: px(4),
                row_gap: px(4),
                padding: UiRect::all(px(4)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
                overflow: Overflow {
                    x: OverflowAxis::Clip,
                    y: OverflowAxis::Scroll,
                },
            }
            BackgroundColor({colors::WORKSPACE_BG})
            BorderColor::all(colors::PANEL_BORDER)
            UiScreensListScrollArea
        })
        .id();
    for doc_path in &ui_docs {
        let active = state.active_doc.as_deref() == Some(doc_path.as_str());
        let short = doc_path
            .strip_prefix("ui/")
            .unwrap_or(doc_path)
            .strip_suffix(".hks")
            .unwrap_or(doc_path)
            .to_string();
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(7), px(3)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({if active { colors::ROW_SELECTED_BG } else { colors::GRAPH_PORT_BG }})
                BorderColor::all(if active { colors::ROW_SELECTED_BORDER } else { colors::PANEL_BORDER })
                SelectUiDocChip({doc_path.clone()})
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_select_ui_doc_press)
                Children [
                    Text({short})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(screens_wrap).add_child(chip);
    }
    commands.entity(left_ent).add_child(screens_wrap);

    // Multi-export active `global fn` entry selector
    if state.model.outline.entries.len() > 1 {
        let entry_hdr = spawn_section_title(
            commands,
            &format!("EXPORTED ENTRIES ({})", state.model.outline.entries.len()),
        );
        commands.entity(left_ent).add_child(entry_hdr);

        let entry_wrap = commands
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
        for entry in &state.model.outline.entries {
            let active = state.active_entry.as_deref() == Some(entry.name.as_str());
            let lbl = format!("fn {}", entry.name);
            let chip = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(6), px(2)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(3)),
                    }
                    BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG }})
                    BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                    SelectUiEntryChip({entry.name.clone()})
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_select_ui_entry_press)
                    Children [
                        Text({lbl})
                        TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(10.0) }
                        TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(entry_wrap).add_child(chip);
        }
        commands.entity(left_ent).add_child(entry_wrap);
    }

    // Quick "+ New Template" chips
    let tmpl_title = spawn_section_title(commands, "NEW UI TEMPLATE");
    commands.entity(left_ent).add_child(tmpl_title);
    let tmpl_row = commands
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
    for tmpl in [
        UiScreenTemplate::Dialogue,
        UiScreenTemplate::Choice,
        UiScreenTemplate::Title,
        UiScreenTemplate::Menu,
        UiScreenTemplate::Save,
        UiScreenTemplate::Load,
        UiScreenTemplate::History,
        UiScreenTemplate::Settings,
        UiScreenTemplate::Overlay,
    ] {
        let label = format!("+ {}", tmpl.label());
        let btn = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(6), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({colors::TOOLBAR_BG})
                BorderColor::all(colors::PANEL_BORDER)
                CreateUiTemplateBtn(tmpl)
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_create_ui_template_press)
                Children [
                    Text({label})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({colors::CALL_CYAN})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(tmpl_row).add_child(btn);
    }
    commands.entity(left_ent).add_child(tmpl_row);

    // Section: WIDGET HIERARCHY
    let tree_title = spawn_section_title(
        commands,
        &format!("WIDGET HIERARCHY ({})", state.model.nodes.len()),
    );
    commands.entity(left_ent).add_child(tree_title);

    for node in &state.model.nodes {
        let selected = state.selected_widget == Some(node.id);
        let (glyph, accent) = widget_icon_and_color(node.kind);
        let indent = (node.depth as f32 * 12.0).min(72.0);
        let lbl = node.label.clone();
        let row = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(6),
                    padding: UiRect {
                        left: px(6.0 + indent),
                        right: px(6.0),
                        top: px(4.0),
                        bottom: px(4.0),
                    },
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                    overflow: Overflow::clip(),
                }
                BackgroundColor({if selected { colors::ROW_SELECTED_BG } else { Color::NONE }})
                BorderColor::all(if selected { colors::ROW_SELECTED_BORDER } else { Color::NONE })
                SelectUiWidgetRow({node.id})
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_select_widget_row_press)
                Children [
                    @{icons::icon(glyph, 12.0, accent)}
                    --
                    Text({lbl})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({if selected { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                    TextLayout { linebreak: LineBreak::NoWrap }
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(left_ent).add_child(row);
    }
}
