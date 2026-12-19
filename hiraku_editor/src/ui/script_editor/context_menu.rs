use super::components::{
    CodeEditorSurface, FileContextAction, FileContextMenuPopup, ScriptWorkspaceRoot,
};
use super::explorer::{active_palette, jump_to_navigation_location};
use super::keyboard_ime::after_buffer_mutated;
use super::state::{ScriptContextMenuState, ScriptEditorState};
use super::tabs::format_active_code_buffer;
use crate::icons;
use crate::icons::Icon;
use crate::layout::WorkbenchWorkspaceTab;
use crate::model::EditorProject;
use crate::theme::{ThemeManager, colors};
use crate::ui::quick_jump::{
    CreateModalState, RenameModalState, suggest_next_folder_path, suggest_next_script_path,
};
use bevy::clipboard::Clipboard;
use bevy::feathers::constants::fonts;
use bevy::input_focus::{FocusCause, InputFocus};
use bevy::picking::cursor::EntityCursor;
use bevy::prelude::{
    AlignItems, BackgroundColor, BorderColor, BorderRadius, Children, Color, Commands,
    CommandsSceneExt, ComputedNode, Display, Entity, EntityEvent, FlexDirection, FontSize,
    JustifyContent, MessageWriter, Node, On, Pickable, PointerButton, PointerOut, PointerOver,
    PointerPress, Query, Res, ResMut, Text, TextColor, TextFont, UiGlobalTransform, UiRect, Val,
    With, bsn, on, percent, px,
};
use bevy::text::FontSourceTemplate;
use bevy::window::{RequestRedraw, SystemCursorIcon};
use hiraku_lsp::NavigationLocation;

pub(super) fn on_context_menu_row_over(
    over: On<PointerOver>,
    theme_mgr: Option<Res<ThemeManager>>,
    mut q_bg: Query<&mut BackgroundColor, With<FileContextAction>>,
) {
    if let Ok(mut bg) = q_bg.get_mut(over.event_target()) {
        bg.0 = active_palette(theme_mgr.as_deref()).row_hover;
    }
}

pub(super) fn on_context_menu_row_out(
    out: On<PointerOut>,
    mut q_bg: Query<&mut BackgroundColor, With<FileContextAction>>,
) {
    if let Ok(mut bg) = q_bg.get_mut(out.event_target()) {
        bg.0 = Color::NONE;
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn on_context_menu_action_press(
    mut press: On<PointerPress>,
    q: Query<&FileContextAction>,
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
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(action) = q.get(press.event_target()) else {
        return;
    };
    match action.clone() {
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
            state.references_popup.open_for(symbol_name, origin, references);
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
    state.context_menu_dirty = true;
    redraw.write(RequestRedraw);
    press.propagate(false);
}

pub(super) fn format_compact_location(active_file: &str, loc: &NavigationLocation) -> String {
    if loc.path == active_file {
        format!("Ln {}", loc.line)
    } else {
        let name = loc.path.rsplit('/').next().unwrap_or(&loc.path);
        format!("{name}:{}", loc.line)
    }
}

pub(super) fn spawn_context_menu_row(
    commands: &mut Commands,
    popup_ent: Entity,
    ic: Icon,
    label: String,
    hint: Option<String>,
    col: Color,
    hint_col: Color,
    action: FileContextAction,
) {
    let hint_text = hint.unwrap_or_default();
    let has_hint = !hint_text.is_empty();
    let btn = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                height: px(25),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                padding: UiRect::horizontal(px(8)),
                column_gap: px(12),
                border_radius: BorderRadius::all(px(4)),
            }
            action
            BackgroundColor({Color::NONE})
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_context_menu_row_over)
            on(on_context_menu_row_out)
            on(on_context_menu_action_press)
            Children [
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(7),
                }
                Pickable::IGNORE
                Children [
                    @{icons::icon(ic, 12.0, col)}
                    --
                    Text({label})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.5),
                    }
                    TextColor({col})
                    Pickable::IGNORE
                ]
            ]
        })
        .id();
    if has_hint {
        let hint_ent = commands
            .spawn_scene(bsn! {
                Text({hint_text})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::MONO),
                    font_size: FontSize::Px(10.0),
                }
                TextColor({hint_col})
                Pickable::IGNORE
            })
            .id();
        commands.entity(btn).add_child(hint_ent);
    }
    commands.entity(popup_ent).add_child(btn);
}

pub(super) fn spawn_context_menu_separator(commands: &mut Commands, popup_ent: Entity, border_col: Color) {
    let sep = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                height: px(1),
                margin: UiRect::vertical(px(3)),
            }
            BackgroundColor({border_col})
            Pickable::IGNORE
        })
        .id();
    commands.entity(popup_ent).add_child(sep);
}

#[allow(clippy::too_many_arguments)]
pub(super) fn rebuild_file_context_menu(
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    theme_mgr: Option<Res<ThemeManager>>,
    project: Res<EditorProject>,
    mut state: ResMut<ScriptEditorState>,
    q_root: Query<(&ComputedNode, &UiGlobalTransform), With<ScriptWorkspaceRoot>>,
    mut q_popup: Query<
        (Entity, &mut Node, &mut BackgroundColor, &mut BorderColor),
        With<FileContextMenuPopup>,
    >,
    mut commands: Commands,
) {
    if !state.context_menu_dirty {
        return;
    }
    state.context_menu_dirty = false;
    let Ok((popup_ent, mut node, mut popup_bg, mut popup_border)) = q_popup.single_mut() else {
        return;
    };
    commands.entity(popup_ent).despawn_children();
    if *workspace_tab != WorkbenchWorkspaceTab::Script {
        node.display = Display::None;
        return;
    }
    let Some(menu) = state.context_menu.clone() else {
        node.display = Display::None;
        return;
    };
    node.display = Display::Flex;

    let palette = active_palette(theme_mgr.as_deref());
    popup_bg.0 = if palette.is_dark {
        Color::srgba(0.12, 0.128, 0.144, 0.98)
    } else {
        Color::srgba(0.988, 0.991, 0.996, 0.99)
    };
    *popup_border = BorderColor::all(palette.panel_border);

    let (root_left, root_top, root_w, root_h) = q_root
        .single()
        .map(|(c, tf)| {
            let inv = c.inverse_scale_factor();
            let size = c.size() * inv;
            let (_, _, center_phys) = tf.to_scale_angle_translation();
            let center = center_phys * inv;
            (
                center.x - size.x * 0.5,
                center.y - size.y * 0.5,
                size.x,
                size.y,
            )
        })
        .unwrap_or((0.0, 36.0, 1280.0, 720.0));

    match menu {
        ScriptContextMenuState::FileTree(file_menu) => {
            node.min_width = px(164);
            node.max_width = Val::Auto;
            let items: Vec<(Icon, &str, Color, FileContextAction)> = if file_menu.is_folder {
                let mut v = vec![
                    (
                        Icon::FilePlus,
                        "New Script",
                        palette.text_primary,
                        FileContextAction::NewFileInFolder(file_menu.target_path.clone()),
                    ),
                    (
                        Icon::FolderPlus,
                        "New Subfolder",
                        palette.text_primary,
                        FileContextAction::NewFolderInFolder(file_menu.target_path.clone()),
                    ),
                ];
                if file_menu.target_path.starts_with("scripts/")
                    && file_menu.target_path != "scripts"
                {
                    v.push((
                        Icon::Pencil,
                        "Rename Folder",
                        palette.text_primary,
                        FileContextAction::RenameFolder(file_menu.target_path.clone()),
                    ));
                    v.push((
                        Icon::Trash2,
                        "Delete Folder",
                        colors::ERROR_RED,
                        FileContextAction::DeleteFolder(file_menu.target_path.clone()),
                    ));
                }
                v
            } else {
                let is_hks = project.documents.contains_key(&file_menu.target_path);
                let mut v = vec![(
                    Icon::FileCode,
                    "Open",
                    palette.text_primary,
                    FileContextAction::OpenFile(file_menu.target_path.clone()),
                )];
                if is_hks {
                    v.push((
                        Icon::Workflow,
                        "Open in Story Tab",
                        palette.text_primary,
                        FileContextAction::OpenInStory(file_menu.target_path.clone()),
                    ));
                    v.push((
                        Icon::Pencil,
                        "Rename",
                        palette.text_primary,
                        FileContextAction::RenameFile(file_menu.target_path.clone()),
                    ));
                    v.push((
                        Icon::Trash2,
                        "Delete",
                        colors::ERROR_RED,
                        FileContextAction::DeleteFile(file_menu.target_path.clone()),
                    ));
                }
                v
            };

            let est_w = 188.0;
            let est_h = items.len() as f32 * 27.0 + 12.0;
            let rel_x =
                (file_menu.pos_logical.x - root_left).clamp(8.0, (root_w - est_w - 8.0).max(8.0));
            let rel_y =
                (file_menu.pos_logical.y - root_top).clamp(8.0, (root_h - est_h - 8.0).max(8.0));
            node.left = px(rel_x);
            node.top = px(rel_y);

            for (ic, label, col, action) in items {
                spawn_context_menu_row(
                    &mut commands,
                    popup_ent,
                    ic,
                    label.to_string(),
                    None,
                    col,
                    palette.text_muted,
                    action,
                );
            }
        }
        ScriptContextMenuState::CodeEditor(code_menu) => {
            let has_nav = code_menu.definition.is_some() || !code_menu.references.is_empty();
            let row_count = usize::from(code_menu.definition.is_some())
                + usize::from(!code_menu.references.is_empty())
                + if code_menu.read_only { 2 } else { 5 };
            let sep_count = usize::from(has_nav) + usize::from(!code_menu.read_only);
            let est_w = 248.0;
            let est_h = 12.0 + row_count as f32 * 27.0 + sep_count as f32 * 7.0;

            node.min_width = px(224.0);
            node.max_width = px(320.0);
            let rel_x =
                (code_menu.pos_logical.x - root_left).clamp(8.0, (root_w - est_w - 8.0).max(8.0));
            let rel_y =
                (code_menu.pos_logical.y - root_top).clamp(8.0, (root_h - est_h - 8.0).max(8.0));
            node.left = px(rel_x);
            node.top = px(rel_y);

            if let Some(def) = code_menu.definition {
                let badge = format!(
                    "{}  F12",
                    format_compact_location(&code_menu.active_file, &def)
                );
                spawn_context_menu_row(
                    &mut commands,
                    popup_ent,
                    Icon::ArrowRight,
                    "Go to Definition".to_string(),
                    Some(badge),
                    palette.text_primary,
                    palette.text_muted,
                    FileContextAction::JumpToLocation(def),
                );
            }

            // Single clean IDE-style `Go to References` action opening the References Popup.
            if !code_menu.references.is_empty() {
                let shortcut = if cfg!(target_os = "macos") {
                    "⇧F12"
                } else {
                    "Shift+F12"
                };
                let badge = format!("({})  {shortcut}", code_menu.references.len());
                spawn_context_menu_row(
                    &mut commands,
                    popup_ent,
                    Icon::Search,
                    "Go to References".to_string(),
                    Some(badge),
                    palette.text_primary,
                    palette.text_muted,
                    FileContextAction::OpenReferencesPopup {
                        symbol_name: code_menu.symbol_name,
                        references: code_menu.references,
                    },
                );
            }

            if has_nav {
                spawn_context_menu_separator(&mut commands, popup_ent, palette.panel_border);
            }

            let is_mac = cfg!(target_os = "macos");
            if !code_menu.read_only {
                spawn_context_menu_row(
                    &mut commands,
                    popup_ent,
                    Icon::Scissors,
                    "Cut".to_string(),
                    Some(if is_mac { "⌘X" } else { "Ctrl+X" }.to_string()),
                    palette.text_primary,
                    palette.text_muted,
                    FileContextAction::CutSelection,
                );
            }
            spawn_context_menu_row(
                &mut commands,
                popup_ent,
                Icon::Copy,
                "Copy".to_string(),
                Some(if is_mac { "⌘C" } else { "Ctrl+C" }.to_string()),
                palette.text_primary,
                palette.text_muted,
                FileContextAction::CopySelection,
            );
            if !code_menu.read_only {
                spawn_context_menu_row(
                    &mut commands,
                    popup_ent,
                    Icon::Clipboard,
                    "Paste".to_string(),
                    Some(if is_mac { "⌘V" } else { "Ctrl+V" }.to_string()),
                    palette.text_primary,
                    palette.text_muted,
                    FileContextAction::PasteClipboard,
                );
            }
            spawn_context_menu_row(
                &mut commands,
                popup_ent,
                Icon::Check,
                "Select All".to_string(),
                Some(if is_mac { "⌘A" } else { "Ctrl+A" }.to_string()),
                palette.text_primary,
                palette.text_muted,
                FileContextAction::SelectAll,
            );

            if !code_menu.read_only {
                spawn_context_menu_separator(&mut commands, popup_ent, palette.panel_border);
                let shortcut = if is_mac { "⌘⇧F" } else { "Ctrl+Shift+F" };
                spawn_context_menu_row(
                    &mut commands,
                    popup_ent,
                    Icon::Sparkles,
                    "Format Document".to_string(),
                    Some(shortcut.to_string()),
                    palette.text_primary,
                    palette.text_muted,
                    FileContextAction::FormatActiveDocument,
                );
            }
        }
    }
}
