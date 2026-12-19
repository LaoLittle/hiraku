use super::components::{
    CodeEditorSurface, FileContextMenuPopup, FileExplorerPane, FileExplorerScrollArea,
    FileExplorerSearchInput, FileExplorerTreeList, FileTreeFileRow, FileTreeFolderNewFileBtn,
    FileTreeFolderRow,
};
use super::lsp::{diag_error_warn_counts, scan_project_hson_files};
use super::state::{FileContextMenuState, ScriptContextMenuState, ScriptEditorState};
use super::{EXPLORER_MAX_WIDTH, EXPLORER_MIN_WIDTH};
use crate::icons;
use crate::icons::Icon;
use crate::layout::{Tooltip, WorkbenchWorkspaceTab};
use crate::model::EditorProject;
use crate::model::code_buffer::clamp_to_char_boundary;
use crate::theme::{EditorPalette, ThemeManager, colors};
use crate::ui::quick_jump::{CreateModalState, suggest_next_folder_path, suggest_next_script_path};
use bevy::feathers::constants::fonts;
use bevy::input::mouse::{MouseScrollUnit, MouseWheel};
use bevy::input_focus::{FocusCause, InputFocus};
use bevy::picking::cursor::EntityCursor;
use bevy::picking::hover::HoverMap;
use bevy::prelude::{
    AlignItems, BackgroundColor, BorderColor, BorderRadius, ButtonInput, ChildOf, Children, Color,
    Commands, CommandsSceneExt, ComputedNode, Display, Entity, EntityEvent, FlexDirection,
    FontSize, JustifyContent, MessageReader, MessageWriter, MouseButton, Node, On, Overflow,
    Pickable, PointerButton, PointerPress, Query, Res, ResMut, ScrollPosition, Text, TextColor,
    TextFont, TextLayout, UiRect, Window, With, bsn, on, percent, px,
};
use bevy::text::{EditableText, FontSourceTemplate, TextEditChange};
use bevy::ui_widgets::Activate;
use bevy::window::{PrimaryWindow, RequestRedraw, SystemCursorIcon};
use hiraku_lsp::{NavigationLocation, is_builtin_uri};
use std::collections::{BTreeMap, HashMap};

// ---------------------------------------------------------------------------
// File Explorer Interactions & Tree Rebuild
// ---------------------------------------------------------------------------

pub(super) fn on_explorer_search_changed(
    change: On<TextEditChange>,
    focus: Res<InputFocus>,
    q: Query<&EditableText, With<FileExplorerSearchInput>>,
    mut state: ResMut<ScriptEditorState>,
) {
    if focus.get() != Some(change.event_target()) {
        return;
    }
    if let Ok(editable) = q.get(change.event_target()) {
        let next = editable.value().to_string();
        if state.explorer_filter != next {
            state.explorer_filter = next;
            state.tree_dirty = true;
        }
    }
}

pub(super) fn on_explorer_new_file_clicked(
    _: On<Activate>,
    project: Res<EditorProject>,
    state: Res<ScriptEditorState>,
    mut create_modal: ResMut<CreateModalState>,
) {
    let suggested = suggest_next_script_path(&project, state.selected_folder.as_deref());
    create_modal.open_for_script(suggested, None);
}

pub(super) fn on_explorer_new_folder_clicked(
    _: On<Activate>,
    project: Res<EditorProject>,
    state: Res<ScriptEditorState>,
    mut create_modal: ResMut<CreateModalState>,
) {
    let suggested = suggest_next_folder_path(&project, state.selected_folder.as_deref());
    create_modal.open_for_folder(suggested, None);
}

pub(super) fn on_explorer_refresh_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<ScriptEditorState>,
) {
    project.refresh_assets();
    state.project_hson_files = scan_project_hson_files(&project);
    state.hson_scan_revision = project.assets_revision;
    state.tree_dirty = true;
}

pub(super) fn on_explorer_splitter_press(
    mut press: On<PointerPress>,
    mut state: ResMut<ScriptEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    state.dragging_splitter = true;
    press.propagate(false);
}

pub(super) fn on_folder_row_press(
    mut press: On<PointerPress>,
    q: Query<&FileTreeFolderRow>,
    mut state: ResMut<ScriptEditorState>,
) {
    let Ok(row) = q.get(press.event_target()) else {
        return;
    };
    if press.button == PointerButton::Primary {
        let path = row.folder_path.clone();
        if state.collapsed_folders.contains(&path) {
            state.collapsed_folders.remove(&path);
        } else {
            state.collapsed_folders.insert(path.clone());
        }
        state.selected_folder = Some(path);
        state.context_menu = None;
        state.tree_dirty = true;
        state.context_menu_dirty = true;
        press.propagate(false);
    } else if press.button == PointerButton::Secondary {
        state.selected_folder = Some(row.folder_path.clone());
        state.context_menu = Some(ScriptContextMenuState::FileTree(FileContextMenuState {
            target_path: row.folder_path.clone(),
            is_folder: true,
            pos_logical: press.pointer.position,
        }));
        state.context_menu_dirty = true;
        press.propagate(false);
    }
}

pub(super) fn on_folder_new_file_press(
    mut press: On<PointerPress>,
    q: Query<&FileTreeFolderNewFileBtn>,
    project: Res<EditorProject>,
    mut create_modal: ResMut<CreateModalState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(btn) = q.get(press.event_target()) {
        let suggested = suggest_next_script_path(&project, Some(&btn.folder_path));
        create_modal.open_for_script(suggested, None);
        press.propagate(false);
    }
}

pub(super) fn on_file_row_press(
    mut press: On<PointerPress>,
    q: Query<&FileTreeFileRow>,
    q_surface: Query<Entity, With<CodeEditorSurface>>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<ScriptEditorState>,
    mut focus: ResMut<InputFocus>,
) {
    let Ok(row) = q.get(press.event_target()) else {
        return;
    };
    if press.button == PointerButton::Primary {
        let path = row.file_path.clone();
        state.open_file(&project, &path, None);
        if project.documents.contains_key(&path) {
            project.open_script(&path);
        }
        if let Ok(surface) = q_surface.single() {
            focus.set(surface, FocusCause::Pressed);
        }
        state.context_menu = None;
        state.context_menu_dirty = true;
        press.propagate(false);
    } else if press.button == PointerButton::Secondary {
        state.context_menu = Some(ScriptContextMenuState::FileTree(FileContextMenuState {
            target_path: row.file_path.clone(),
            is_folder: false,
            pos_logical: press.pointer.position,
        }));
        state.context_menu_dirty = true;
        press.propagate(false);
    }
}

pub(super) fn jump_to_navigation_location(
    state: &mut ScriptEditorState,
    project: &mut EditorProject,
    loc: &NavigationLocation,
) {
    state.open_file(project, &loc.path, Some(loc.line));
    if !is_builtin_uri(&loc.path) && project.documents.contains_key(&loc.path) {
        project.open_script(&loc.path);
    }
    if let Some(entry) = state.buffers.get_mut(&loc.path) {
        let start = clamp_to_char_boundary(entry.buffer.text(), loc.span.start);
        let end = clamp_to_char_boundary(entry.buffer.text(), loc.span.end);
        if end > start && !entry.buffer.text()[start..end].contains('\n') {
            // Select the matched token while keeping `cursor == start` for caret & navigation tests.
            entry.buffer.set_selection_range(end, start);
        } else {
            entry.buffer.set_cursor(start, false);
        }
        let (line, _) = entry.buffer.offset_to_line_col(start);
        entry.scroll_y = (entry.line_top_doc_y(line) - 120.0).max(0.0);
    }
    state.references_popup.close();
    state.reset_caret_blink();
    state.completion.close();
    state.hover.clear();
    state.content_dirty = true;
    state.overlay_dirty = true;
    state.tabs_dirty = true;
    state.banner_dirty = true;
    state.tree_dirty = true;
}

pub(super) fn active_palette(theme_mgr: Option<&ThemeManager>) -> EditorPalette {
    theme_mgr
        .map(|tm| tm.active.clone())
        .unwrap_or_else(EditorPalette::dark)
}

#[derive(Default)]
pub(super) struct FileTreeNode {
    pub(super) folders: BTreeMap<String, FileTreeNode>,
    pub(super) files: Vec<String>,
}

impl FileTreeNode {
    fn insert_file(&mut self, full_path: &str) {
        let parts: Vec<&str> = full_path.split('/').filter(|s| !s.is_empty()).collect();
        if parts.is_empty() {
            return;
        }
        let mut cursor = self;
        for dir in &parts[..parts.len() - 1] {
            cursor = cursor.folders.entry((*dir).to_string()).or_default();
        }
        cursor.files.push(full_path.to_string());
    }
}

pub(super) fn rebuild_file_explorer_tree(
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    project: Res<EditorProject>,
    mut state: ResMut<ScriptEditorState>,
    q_list: Query<Entity, With<FileExplorerTreeList>>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    if *workspace_tab != WorkbenchWorkspaceTab::Script || !state.tree_dirty {
        return;
    }
    let Ok(list_ent) = q_list.single() else {
        return;
    };
    state.tree_dirty = false;
    commands.entity(list_ent).despawn_children();

    let filter = state.explorer_filter.trim().to_ascii_lowercase();

    // Count diagnostics per file path from both project diagnostics/warnings and open buffers.
    let mut diag_counts: HashMap<String, (usize, usize)> = HashMap::new();
    for d in &project.diagnostics {
        let entry = diag_counts.entry(d.path.clone()).or_default();
        entry.0 += 1;
    }
    for w in &project.warnings {
        let entry = diag_counts.entry(w.path.clone()).or_default();
        entry.1 += 1;
    }
    for (path, buf) in &state.buffers {
        if !buf.diagnostics.is_empty() {
            let (errs, warns) = diag_error_warn_counts(&buf.diagnostics);
            let entry = diag_counts.entry(path.clone()).or_default();
            entry.0 = entry.0.max(errs);
            entry.1 = entry.1.max(warns);
        }
    }

    let mut root = FileTreeNode::default();
    for path in project.documents.keys() {
        if filter.is_empty() || path.to_ascii_lowercase().contains(&filter) {
            root.insert_file(path);
        }
    }
    for path in &state.project_hson_files {
        if filter.is_empty() || path.to_ascii_lowercase().contains(&filter) {
            root.insert_file(path);
        }
    }

    let mut row_count = 0usize;
    spawn_tree_node(
        &mut commands,
        list_ent,
        &root,
        "",
        0,
        !filter.is_empty(),
        &project,
        &state,
        &diag_counts,
        &mut row_count,
    );

    if row_count == 0 {
        let empty = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    padding: UiRect::all(px(12)),
                }
                Children [
                    Text("No matching project files")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.5),
                    }
                    TextColor({colors::TEXT_MUTED})
                ]
            })
            .id();
        commands.entity(list_ent).add_child(empty);
    }
    redraw.write(RequestRedraw);
}

#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_tree_node(
    commands: &mut Commands,
    parent: Entity,
    node: &FileTreeNode,
    prefix: &str,
    depth: usize,
    force_expand: bool,
    project: &EditorProject,
    state: &ScriptEditorState,
    diag_counts: &HashMap<String, (usize, usize)>,
    row_count: &mut usize,
) {
    let indent_px = 6.0 + depth as f32 * 14.0;
    for (folder_name, child) in &node.folders {
        let full_folder = if prefix.is_empty() {
            folder_name.clone()
        } else {
            format!("{prefix}/{folder_name}")
        };
        let collapsed = !force_expand && state.collapsed_folders.contains(&full_folder);
        let chevron = if collapsed {
            Icon::ChevronRight
        } else {
            Icon::ChevronDown
        };
        let folder_icon = if collapsed {
            Icon::Folder
        } else {
            Icon::FolderOpen
        };
        let folder_color = if full_folder == "ui" || full_folder.starts_with("ui/") {
            colors::CMD_SEQUENCE
        } else if full_folder == "scripts" || full_folder.starts_with("scripts/") {
            colors::CALL_CYAN
        } else {
            colors::PAUSE_AMBER
        };
        let is_selected = state.selected_folder.as_deref() == Some(full_folder.as_str());
        let bg = if is_selected {
            Color::srgba(0.20, 0.25, 0.34, 0.45)
        } else {
            Color::NONE
        };
        let folder_label = folder_name.clone();
        let row_path = full_folder.clone();
        let btn_path = full_folder.clone();
        let row = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    height: px(24),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    padding: UiRect {
                        left: px(indent_px),
                        right: px(6),
                        top: px(0),
                        bottom: px(0),
                    },
                    border_radius: BorderRadius::all(px(4)),
                }
                FileTreeFolderRow { folder_path: {row_path} }
                BackgroundColor({bg})
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_folder_row_press)
                Children [
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(5),
                        flex_grow: 1.0,
                        min_width: px(0),
                        overflow: Overflow::clip(),
                    }
                    Pickable::IGNORE
                    Children [
                        @{icons::icon(chevron, 11.5, colors::TEXT_MUTED)}
                        --
                        @{icons::icon(folder_icon, 13.0, folder_color)}
                        --
                        Text({folder_label})
                        TextLayout::no_wrap()
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: FontSize::Px(11.5),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                        Pickable::IGNORE
                    ]
                    --
                    Node {
                        width: px(18),
                        height: px(18),
                        justify_content: JustifyContent::Center,
                        align_items: AlignItems::Center,
                        border_radius: BorderRadius::all(px(3)),
                    }
                    FileTreeFolderNewFileBtn { folder_path: {btn_path} }
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    Tooltip("New Script Here")
                    on(on_folder_new_file_press)
                    Children [
                        @{icons::icon(Icon::Plus, 11.0, colors::TEXT_MUTED)}
                    ]
                ]
            })
            .id();
        commands.entity(parent).add_child(row);
        *row_count += 1;

        if !collapsed {
            spawn_tree_node(
                commands,
                parent,
                child,
                &full_folder,
                depth + 1,
                force_expand,
                project,
                state,
                diag_counts,
                row_count,
            );
        }
    }

    let mut files = node.files.clone();
    files.sort();
    for file_path in files {
        let file_name = file_path
            .rsplit('/')
            .next()
            .unwrap_or(&file_path)
            .to_string();
        let active = state.active_file.as_deref() == Some(file_path.as_str());
        let dirty = state
            .buffers
            .get(&file_path)
            .map(|b| b.dirty)
            .unwrap_or_else(|| {
                project
                    .documents
                    .get(&file_path)
                    .is_some_and(|d| d.dirty)
            });
        let (errs, warns) = diag_counts.get(&file_path).copied().unwrap_or((0, 0));
        let (file_icon, icon_color) = if file_path.ends_with(".hson") {
            (Icon::Braces, colors::PAUSE_AMBER)
        } else if project.is_ui_script(&file_path) {
            (Icon::LayoutGrid, colors::CMD_SEQUENCE)
        } else {
            (Icon::FileCode, colors::SYN_FUNCTION)
        };
        let bg = if active {
            colors::ROW_SELECTED_BG
        } else {
            Color::NONE
        };
        let border = if active {
            colors::ROW_SELECTED_BORDER
        } else {
            Color::NONE
        };
        let text_color = if errs > 0 {
            colors::ERROR_RED
        } else if active {
            colors::TEXT_PRIMARY
        } else {
            Color::srgb(0.82, 0.84, 0.88)
        };
        let badge_text = if errs > 0 {
            format!("{errs}")
        } else if warns > 0 {
            format!("{warns}")
        } else {
            String::new()
        };
        let badge_color = if errs > 0 {
            colors::ERROR_RED
        } else {
            colors::PAUSE_AMBER
        };
        let row_file = file_path.clone();
        let file_indent = indent_px + 12.0;

        let row = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    height: px(24),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    padding: UiRect {
                        left: px(file_indent),
                        right: px(6),
                        top: px(0),
                        bottom: px(0),
                    },
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                FileTreeFileRow { file_path: {row_file} }
                BackgroundColor({bg})
                BorderColor::all(border)
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_file_row_press)
                Children [
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(5),
                        flex_grow: 1.0,
                        min_width: px(0),
                        overflow: Overflow::clip(),
                    }
                    Pickable::IGNORE
                    Children [
                        @{icons::icon(file_icon, 12.5, icon_color)}
                        --
                        Text({file_name})
                        TextLayout::no_wrap()
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(11.5),
                        }
                        TextColor({text_color})
                        Pickable::IGNORE
                    ]
                    --
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(4),
                        flex_shrink: 0.0,
                    }
                    Pickable::IGNORE
                    Children [
                        Node {
                            width: px(6),
                            height: px(6),
                            border_radius: BorderRadius::all(px(3)),
                            display: {if dirty { Display::Flex } else { Display::None }},
                        }
                        BackgroundColor({colors::DIRTY_DOT})
                        Pickable::IGNORE
                        --
                        Text({badge_text})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(10.0),
                        }
                        TextColor({badge_color})
                        Pickable::IGNORE
                    ]
                ]
            })
            .id();
        commands.entity(parent).add_child(row);
        *row_count += 1;
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_explorer_splitter_and_scroll(
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    buttons: Res<ButtonInput<MouseButton>>,
    mut wheel: MessageReader<MouseWheel>,
    windows: Query<&Window, With<PrimaryWindow>>,
    hover_map: Res<HoverMap>,
    parents: Query<&ChildOf>,
    q_ctx: Query<Entity, With<FileContextMenuPopup>>,
    mut q_pane: Query<&mut Node, With<FileExplorerPane>>,
    mut q_scroll: Query<(Entity, &ComputedNode, &mut ScrollPosition), With<FileExplorerScrollArea>>,
    mut state: ResMut<ScriptEditorState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if *workspace_tab != WorkbenchWorkspaceTab::Script {
        state.dragging_splitter = false;
        return;
    }

    // Dismiss context menu when left-clicking anywhere outside the popup.
    if state.context_menu.is_some() && buttons.just_pressed(MouseButton::Left) {
        let over_ctx = q_ctx.single().ok().is_some_and(|ctx_ent| {
            hover_map.values().any(|hits| {
                hits.keys()
                    .any(|&e| e == ctx_ent || parents.iter_ancestors(e).any(|a| a == ctx_ent))
            })
        });
        if !over_ctx {
            state.context_menu = None;
            state.context_menu_dirty = true;
            redraw.write(RequestRedraw);
        }
    }

    if state.dragging_splitter {
        if !buttons.pressed(MouseButton::Left) {
            state.dragging_splitter = false;
        } else if let Ok(win) = windows.single()
            && let Some(pos) = win.cursor_position()
        {
            let next_w = (pos.x - 6.0).clamp(EXPLORER_MIN_WIDTH, EXPLORER_MAX_WIDTH);
            if (next_w - state.explorer_width).abs() > 0.5 {
                state.explorer_width = next_w;
                if let Ok(mut node) = q_pane.single_mut() {
                    node.width = px(next_w);
                }
                redraw.write(RequestRedraw);
            }
        }
    }

    let events: Vec<MouseWheel> = wheel.read().copied().collect();
    if events.is_empty() || state.references_popup.open {
        return;
    }
    let Ok((scroll_ent, computed, mut scroll_pos)) = q_scroll.single_mut() else {
        return;
    };
    let hovered = hover_map.values().any(|hits| {
        hits.keys()
            .any(|&e| e == scroll_ent || parents.iter_ancestors(e).any(|a| a == scroll_ent))
    });
    if !hovered {
        return;
    }
    let mut dy = 0.0f32;
    for ev in events {
        dy += match ev.unit {
            MouseScrollUnit::Line => ev.y * 34.0,
            MouseScrollUnit::Pixel => ev.y,
        };
    }
    let inv = computed.inverse_scale_factor();
    let max_y = ((computed.content_size().y - computed.size().y) * inv).max(0.0);
    let next_y = (scroll_pos.y - dy).clamp(0.0, max_y);
    if (next_y - scroll_pos.y).abs() > 0.01 {
        scroll_pos.y = next_y;
        redraw.write(RequestRedraw);
    }
}

pub(super) fn parent_folder(rel_path: &str) -> Option<String> {
    let idx = rel_path.rfind('/')?;
    (idx > 0).then(|| rel_path[..idx].to_string())
}
