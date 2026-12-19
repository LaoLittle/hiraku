use super::components::{
    CodeEditorSurface, FileContextAction, FileContextMenuPopup, FileContextMenuRoot,
};
use super::explorer::jump_to_navigation_location;
use super::keyboard_ime::after_buffer_mutated;
use super::state::{ScriptContextMenuState, ScriptEditorState};
use super::tabs::format_active_code_buffer;
use crate::icons::Icon;
use crate::layout::WorkbenchWorkspaceTab;
use crate::model::EditorProject;
use crate::ui::quick_jump::{
    CreateModalState, RenameModalState, suggest_next_folder_path, suggest_next_script_path,
};
use crate::ui::widgets::{
    ContextMenuActionSelected, ContextMenuItem, OverlayDismissReason, OverlayDismissed,
    dismiss_overlay, spawn_context_menu,
};
use bevy::clipboard::Clipboard;
use bevy::input_focus::{FocusCause, InputFocus};
use bevy::prelude::{Commands, Entity, MessageWriter, On, Query, Res, ResMut, Vec2, With, World};
use bevy::window::RequestRedraw;
use hiraku_lsp::NavigationLocation;

#[allow(clippy::too_many_arguments)]
pub(super) fn on_context_menu_action_selected(
    ev: On<ContextMenuActionSelected>,
    roots: Query<&FileContextMenuRoot>,
    q_surface: Query<Entity, With<CodeEditorSurface>>,
    mut clipboard: ResMut<Clipboard>,
    mut project: ResMut<EditorProject>,
    mut workspace_tab: ResMut<WorkbenchWorkspaceTab>,
    mut state: ResMut<ScriptEditorState>,
    mut create_modal: ResMut<CreateModalState>,
    mut rename_modal: ResMut<RenameModalState>,
    mut focus: ResMut<InputFocus>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Some(action) = roots.get(ev.entity).ok().and_then(|root| {
        ev.action_id
            .parse::<usize>()
            .ok()
            .and_then(|index| root.actions.get(index).cloned())
    }) else {
        return;
    };
    match action {
        FileContextAction::OpenFile(path) => {
            state.open_file(&project, &path, None);
            if project.documents.contains_key(&path) {
                project.open_script(&path);
            }
        }
        FileContextAction::OpenInStory(path) => {
            if project.documents.contains_key(&path) {
                project.open_script(&path);
                *workspace_tab = WorkbenchWorkspaceTab::Story;
            }
        }
        FileContextAction::RenameFile(path) => {
            rename_modal.open_for_script(path);
        }
        FileContextAction::DeleteFile(path) => {
            if project.delete_script(&path) {
                state.close_tab(&path);
                state.tree_dirty = true;
            }
        }
        FileContextAction::NewFileInFolder(folder) => {
            let suggested = suggest_next_script_path(&project, Some(&folder));
            create_modal.open_for_script(suggested, None);
        }
        FileContextAction::NewFolderInFolder(folder) => {
            let suggested = suggest_next_folder_path(&project, Some(&folder));
            create_modal.open_for_folder(suggested, None);
        }
        FileContextAction::RenameFolder(folder) => {
            let rel = folder.strip_prefix("scripts/").unwrap_or(&folder);
            if !rel.is_empty() && rel != "scripts" && rel != "ui" {
                rename_modal.open_for_folder(rel.to_string());
            }
        }
        FileContextAction::DeleteFolder(folder) => {
            let rel = folder.strip_prefix("scripts/").unwrap_or(&folder);
            if !rel.is_empty() && rel != "scripts" && rel != "ui" {
                let removed = project.delete_folder(rel);
                if removed > 0 {
                    state.tree_dirty = true;
                    state.tabs_dirty = true;
                }
            }
        }
        FileContextAction::JumpToLocation(loc) => {
            jump_to_navigation_location(&mut state, &mut project, &loc);
            if let Ok(surface) = q_surface.single() {
                focus.set(surface, FocusCause::Pressed);
            }
        }
        FileContextAction::OpenReferencesPopup {
            symbol_name,
            references,
        } => {
            let origin = state.active_file.clone().unwrap_or_default();
            state
                .references_popup
                .open_for(symbol_name, origin, references);
            state.completion.close();
            state.hover.clear();
        }
        FileContextAction::CopySelection => {
            if let Some((_, entry)) = state.active_entry() {
                let text_to_copy = entry
                    .buffer
                    .selected_text()
                    .map(str::to_string)
                    .unwrap_or_else(|| {
                        let (line, _) = entry.buffer.offset_to_line_col(entry.buffer.cursor);
                        format!("{}\n", entry.buffer.line_str(line))
                    });
                let _ = clipboard.set_text(text_to_copy);
            }
            if let Ok(surface) = q_surface.single() {
                focus.set(surface, FocusCause::Pressed);
            }
        }
        FileContextAction::CutSelection => {
            if !state.is_active_read_only() {
                let mut mutated = false;
                if let Some((_, entry)) = state.active_entry_mut() {
                    if let Some(sel) = entry.buffer.selected_text() {
                        let _ = clipboard.set_text(sel.to_string());
                        entry.buffer.backspace();
                        mutated = true;
                    } else {
                        let (line, _) = entry.buffer.offset_to_line_col(entry.buffer.cursor);
                        let line_text = format!("{}\n", entry.buffer.line_str(line));
                        let _ = clipboard.set_text(line_text);
                        entry.buffer.select_line_at(entry.buffer.cursor);
                        entry.buffer.backspace();
                        mutated = true;
                    }
                }
                if mutated {
                    after_buffer_mutated(&mut state, &mut project, false, false);
                }
            }
            if let Ok(surface) = q_surface.single() {
                focus.set(surface, FocusCause::Pressed);
            }
        }
        FileContextAction::PasteClipboard => {
            if !state.is_active_read_only() {
                let mut read = clipboard.fetch_text();
                match read.poll_result() {
                    Some(Ok(text)) => {
                        if let Some((_, entry)) = state.active_entry_mut() {
                            entry.buffer.insert_text(&text);
                        }
                        after_buffer_mutated(&mut state, &mut project, false, false);
                    }
                    None => {
                        state.pending_paste = Some(read);
                    }
                    Some(Err(_)) => {}
                }
            }
            if let Ok(surface) = q_surface.single() {
                focus.set(surface, FocusCause::Pressed);
            }
        }
        FileContextAction::SelectAll => {
            if let Some((_, entry)) = state.active_entry_mut() {
                entry.buffer.select_all();
                state.overlay_dirty = true;
            }
            if let Ok(surface) = q_surface.single() {
                focus.set(surface, FocusCause::Pressed);
            }
        }
        FileContextAction::FormatActiveDocument => {
            if !state.is_active_read_only() {
                format_active_code_buffer(&mut state, &mut project);
            }
            if let Ok(surface) = q_surface.single() {
                focus.set(surface, FocusCause::Pressed);
            }
        }
    }
    state.context_menu = None;
    state.context_menu_dirty = false;
    redraw.write(RequestRedraw);
}

fn on_file_context_menu_dismissed(
    ev: On<OverlayDismissed>,
    roots: Query<&FileContextMenuRoot>,
    mut state: ResMut<ScriptEditorState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if roots
        .get(ev.entity)
        .is_ok_and(|root| root.revision == state.context_menu_revision)
        && state.context_menu.take().is_some()
    {
        state.context_menu_dirty = false;
        redraw.write(RequestRedraw);
    }
}

pub(super) fn format_compact_location(active_file: &str, loc: &NavigationLocation) -> String {
    if loc.path == active_file {
        format!("Ln {}", loc.line)
    } else {
        let name = loc.path.rsplit('/').next().unwrap_or(&loc.path);
        format!("{name}:{}", loc.line)
    }
}

pub(super) fn build_script_context_menu_items(
    menu: ScriptContextMenuState,
    project: &EditorProject,
) -> (Vec2, Vec<ContextMenuItem>, Vec<FileContextAction>) {
    let mut items = Vec::new();
    let mut actions = Vec::new();
    fn push_action(
        items: &mut Vec<ContextMenuItem>,
        actions: &mut Vec<FileContextAction>,
        icon: Icon,
        label: &str,
        shortcut: Option<String>,
        danger: bool,
        action: FileContextAction,
    ) {
        actions.push(action);
        items.push(ContextMenuItem::Action {
            id: (actions.len() - 1).to_string(),
            label: label.to_string(),
            shortcut,
            icon: Some(icon),
            disabled: false,
            danger,
        });
    }

    let pos = match menu {
        ScriptContextMenuState::FileTree(file_menu) => {
            if file_menu.is_folder {
                push_action(
                    &mut items,
                    &mut actions,
                    Icon::FilePlus,
                    "New Script",
                    None,
                    false,
                    FileContextAction::NewFileInFolder(file_menu.target_path.clone()),
                );
                push_action(
                    &mut items,
                    &mut actions,
                    Icon::FolderPlus,
                    "New Subfolder",
                    None,
                    false,
                    FileContextAction::NewFolderInFolder(file_menu.target_path.clone()),
                );
                if file_menu.target_path.starts_with("scripts/")
                    && file_menu.target_path != "scripts"
                {
                    push_action(
                        &mut items,
                        &mut actions,
                        Icon::Pencil,
                        "Rename Folder",
                        None,
                        false,
                        FileContextAction::RenameFolder(file_menu.target_path.clone()),
                    );
                    push_action(
                        &mut items,
                        &mut actions,
                        Icon::Trash2,
                        "Delete Folder",
                        None,
                        true,
                        FileContextAction::DeleteFolder(file_menu.target_path.clone()),
                    );
                }
            } else {
                let is_hks = project.documents.contains_key(&file_menu.target_path);
                push_action(
                    &mut items,
                    &mut actions,
                    Icon::FileCode,
                    "Open",
                    None,
                    false,
                    FileContextAction::OpenFile(file_menu.target_path.clone()),
                );
                if is_hks {
                    push_action(
                        &mut items,
                        &mut actions,
                        Icon::Workflow,
                        "Open in Story Tab",
                        None,
                        false,
                        FileContextAction::OpenInStory(file_menu.target_path.clone()),
                    );
                    push_action(
                        &mut items,
                        &mut actions,
                        Icon::Pencil,
                        "Rename",
                        None,
                        false,
                        FileContextAction::RenameFile(file_menu.target_path.clone()),
                    );
                    push_action(
                        &mut items,
                        &mut actions,
                        Icon::Trash2,
                        "Delete",
                        None,
                        true,
                        FileContextAction::DeleteFile(file_menu.target_path.clone()),
                    );
                }
            }
            file_menu.pos_logical
        }
        ScriptContextMenuState::CodeEditor(code_menu) => {
            let has_nav = code_menu.definition.is_some() || !code_menu.references.is_empty();
            if let Some(def) = code_menu.definition {
                let badge = format!(
                    "{}  F12",
                    format_compact_location(&code_menu.active_file, &def)
                );
                push_action(
                    &mut items,
                    &mut actions,
                    Icon::ArrowRight,
                    "Go to Definition",
                    Some(badge),
                    false,
                    FileContextAction::JumpToLocation(def),
                );
            }
            if !code_menu.references.is_empty() {
                let shortcut = if cfg!(target_os = "macos") {
                    "⇧F12"
                } else {
                    "Shift+F12"
                };
                let badge = format!("({})  {shortcut}", code_menu.references.len());
                push_action(
                    &mut items,
                    &mut actions,
                    Icon::Search,
                    "Go to References",
                    Some(badge),
                    false,
                    FileContextAction::OpenReferencesPopup {
                        symbol_name: code_menu.symbol_name,
                        references: code_menu.references,
                    },
                );
            }
            if has_nav {
                items.push(ContextMenuItem::Separator);
            }
            let is_mac = cfg!(target_os = "macos");
            if !code_menu.read_only {
                push_action(
                    &mut items,
                    &mut actions,
                    Icon::Scissors,
                    "Cut",
                    Some(if is_mac { "⌘X" } else { "Ctrl+X" }.to_string()),
                    false,
                    FileContextAction::CutSelection,
                );
            }
            push_action(
                &mut items,
                &mut actions,
                Icon::Copy,
                "Copy",
                Some(if is_mac { "⌘C" } else { "Ctrl+C" }.to_string()),
                false,
                FileContextAction::CopySelection,
            );
            if !code_menu.read_only {
                push_action(
                    &mut items,
                    &mut actions,
                    Icon::Clipboard,
                    "Paste",
                    Some(if is_mac { "⌘V" } else { "Ctrl+V" }.to_string()),
                    false,
                    FileContextAction::PasteClipboard,
                );
            }
            push_action(
                &mut items,
                &mut actions,
                Icon::Check,
                "Select All",
                Some(if is_mac { "⌘A" } else { "Ctrl+A" }.to_string()),
                false,
                FileContextAction::SelectAll,
            );
            if !code_menu.read_only {
                items.push(ContextMenuItem::Separator);
                let shortcut = if is_mac { "⌘⇧F" } else { "Ctrl+Shift+F" };
                push_action(
                    &mut items,
                    &mut actions,
                    Icon::Sparkles,
                    "Format Document",
                    Some(shortcut.to_string()),
                    false,
                    FileContextAction::FormatActiveDocument,
                );
            }
            code_menu.pos_logical
        }
    };
    (pos, items, actions)
}

pub(super) fn rebuild_file_context_menu(
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    project: Res<EditorProject>,
    mut state: ResMut<ScriptEditorState>,
    q_anchor: Query<Entity, With<FileContextMenuPopup>>,
    q_open: Query<Entity, With<FileContextMenuRoot>>,
    mut commands: Commands,
) {
    if !state.context_menu_dirty {
        return;
    }
    state.context_menu_dirty = false;
    let Ok(anchor) = q_anchor.single() else {
        return;
    };
    for root in &q_open {
        commands.queue(move |world: &mut World| {
            dismiss_overlay(world, root, OverlayDismissReason::Programmatic)
        });
    }
    if *workspace_tab != WorkbenchWorkspaceTab::Script {
        return;
    }
    let Some(menu) = state.context_menu.clone() else {
        return;
    };
    state.context_menu_revision = state.context_menu_revision.wrapping_add(1);
    let revision = state.context_menu_revision;
    let (position, items, actions) = build_script_context_menu_items(menu, &project);
    commands.queue(move |world: &mut World| {
        let overlay = spawn_context_menu(world, anchor, position, items);
        world
            .entity_mut(overlay.root)
            .insert(FileContextMenuRoot { revision, actions })
            .observe(on_context_menu_action_selected)
            .observe(on_file_context_menu_dismissed);
    });
}
