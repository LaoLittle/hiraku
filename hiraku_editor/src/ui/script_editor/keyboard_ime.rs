use super::completion::{
    accept_selected_completion, cursor_in_destructuring_import_line, refresh_lsp_completions,
};
use super::components::{
    CodeEditorCaretNode, CodeEditorLineText, CodeEditorSurface, CodeEditorTextViewport,
};
use super::explorer::jump_to_navigation_location;
use super::hover_status::offset_in_comment_or_string;
use super::lsp::{canonical_module_name, diag_error_warn_counts};
use super::pointer_input::{compute_horizontal_scroll_metrics, compute_max_line_px};
use super::state::ScriptEditorState;
use super::tabs::format_active_code_buffer;
use super::template_support::overlay_template_highlights;
use super::text_layout::{ByteAffinity, hit_test_line_xy, measure_line_byte_pos};
use super::{
    CODE_LINE_HEIGHT, CODE_PAD_X, CODE_PAD_Y, LARGE_SCRIPT_FAST_PATH_BYTES, LSP_DEBOUNCE_SECS,
    PROJECT_SYNC_DEBOUNCE_SECS,
};
use crate::layout::WorkbenchWorkspaceTab;
use crate::model::EditorProject;
use crate::ui::start_screen::AppViewMode;
use crate::ui::widgets::OverlayStack;
use bevy::clipboard::Clipboard;
use bevy::input::ButtonState;
use bevy::input::keyboard::{Key, KeyboardInput};
use bevy::input_focus::InputFocus;
use bevy::prelude::{
    ButtonInput, ComputedNode, Display, Entity, KeyCode, MessageReader, MessageWriter, Node, Query,
    Real, Res, ResMut, Time, UiGlobalTransform, Vec2, Window, With,
};
use bevy::text::{ComputedTextBlock, TextLayoutInfo};
use bevy::window::{Ime, PrimaryWindow, RequestRedraw};
use hiraku_lsp::DocumentKind;

// ---------------------------------------------------------------------------
// Keyboard, Clipboard, IME & LSP Autocomplete
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_code_editor_keyboard_and_ime(
    view_mode: Res<AppViewMode>,
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    focus: Res<InputFocus>,
    keys: Res<ButtonInput<KeyCode>>,
    overlays: Option<Res<OverlayStack>>,
    mut keyboard_events: MessageReader<KeyboardInput>,
    mut ime_events: MessageReader<Ime>,
    q_surface: Query<Entity, With<CodeEditorSurface>>,
    q_vp: Query<(&ComputedNode, &UiGlobalTransform), With<CodeEditorTextViewport>>,
    q_line_layouts: Query<(&ComputedTextBlock, &TextLayoutInfo), With<CodeEditorLineText>>,
    mut windows: Query<&mut Window, With<PrimaryWindow>>,
    mut clipboard: ResMut<Clipboard>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<ScriptEditorState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let surface_ent = q_surface.single().ok();
    let editor_focused = *view_mode == AppViewMode::Workbench
        && *workspace_tab == WorkbenchWorkspaceTab::Script
        && surface_ent.is_some()
        && focus.get() == surface_ent;

    if editor_focused != state.last_focus_active {
        state.last_focus_active = editor_focused;
        state.overlay_dirty = true;
        if let Ok(mut win) = windows.single_mut()
            && editor_focused
        {
            win.ime_enabled = !state.is_active_read_only();
        }
        if !editor_focused {
            state.completion.close();
            state.completion_dirty = true;
        }
        redraw.write(RequestRedraw);
    }

    let consumed_by_refs_popup = std::mem::take(&mut state.references_popup_consumed_input);
    if !editor_focused || state.references_popup.open || consumed_by_refs_popup {
        keyboard_events.read().for_each(drop);
        ime_events.read().for_each(drop);
        return;
    }

    let read_only = state.is_active_read_only();

    // Keep OS IME enabled only on editable buffers, positioned near the live caret for CJK input.
    if let Ok(mut win) = windows.single_mut() {
        win.ime_enabled = !read_only;
        if !read_only
            && let Ok((vp_computed, vp_tf)) = q_vp.single()
            && let Some((_, entry)) = state.active_entry()
        {
            let inv = vp_computed.inverse_scale_factor();
            let (_, _, center) = vp_tf.to_scale_angle_translation();
            let half = vp_computed.size() * 0.5;
            let (line, _) = entry.buffer.offset_to_line_col(entry.buffer.cursor);
            let line_r = entry.buffer.line_range(line);
            let cursor_rel = entry.buffer.cursor.saturating_sub(line_r.start);
            let (caret_doc_x, caret_sub_row, _) = measure_line_byte_pos(
                line,
                cursor_rel,
                ByteAffinity::Caret,
                entry,
                &state.viewport_pool,
                &q_line_layouts,
                state.cell_width,
            );
            let x = (center.x - half.x) * inv + CODE_PAD_X + caret_doc_x - entry.scroll_x;
            let y = (center.y - half.y) * inv
                + entry.line_top_doc_y(line)
                + (caret_sub_row as f32 + 1.0) * CODE_LINE_HEIGHT
                - entry.scroll_y;
            win.ime_position = Vec2::new(x.max(0.0), y.max(0.0));
        }
    }

    let mut mutated_text = false;
    let mut moved_cursor = false;
    let mut auto_trigger_completion = false;
    let mut explicit_trigger_completion = false;

    // 1. Process IME preedit / commit events (strictly blocked in read-only buffers).
    if read_only {
        ime_events.read().for_each(drop);
    } else {
        for ime in ime_events.read() {
            match ime {
                Ime::Preedit { value, .. } => {
                    if let Some((_, entry)) = state.active_entry_mut() {
                        entry.buffer.preedit = if value.is_empty() {
                            None
                        } else {
                            Some(value.clone())
                        };
                        state.content_dirty = true;
                        state.overlay_dirty = true;
                        redraw.write(RequestRedraw);
                    }
                }
                Ime::Commit { value, .. } => {
                    if let Some((_, entry)) = state.active_entry_mut() {
                        entry.buffer.preedit = None;
                        if !value.is_empty() {
                            entry.buffer.insert_text(value);
                            mutated_text = true;
                        }
                    }
                }
                Ime::Disabled { .. } | Ime::Enabled { .. } => {
                    if let Some((_, entry)) = state.active_entry_mut()
                        && entry.buffer.preedit.take().is_some()
                    {
                        state.content_dirty = true;
                        state.overlay_dirty = true;
                        redraw.write(RequestRedraw);
                    }
                }
            }
        }
    }

    let is_composing = state
        .active_entry()
        .is_some_and(|(_, e)| e.buffer.preedit.is_some());

    let cmd = keys.any_pressed([
        KeyCode::SuperLeft,
        KeyCode::SuperRight,
        KeyCode::ControlLeft,
        KeyCode::ControlRight,
    ]);
    let ctrl = keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]);
    let alt = keys.any_pressed([KeyCode::AltLeft, KeyCode::AltRight]);
    let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    let is_mac = cfg!(target_os = "macos");
    let word_mod = if is_mac { alt } else { ctrl };

    // 2. Process keyboard events.
    let key_events: Vec<KeyboardInput> = keyboard_events.read().cloned().collect();
    for ev in key_events {
        if ev.state != ButtonState::Pressed || is_composing {
            continue;
        }

        // Handle active completion popup keys first.
        if state.completion.open {
            match ev.key_code {
                KeyCode::ArrowDown if !cmd && !alt => {
                    let len = state.completion.items.len();
                    if len > 0 {
                        state.completion.selected = (state.completion.selected + 1) % len;
                        state.completion_dirty = true;
                        redraw.write(RequestRedraw);
                    }
                    continue;
                }
                KeyCode::ArrowUp if !cmd && !alt => {
                    let len = state.completion.items.len();
                    if len > 0 {
                        state.completion.selected = if state.completion.selected == 0 {
                            len - 1
                        } else {
                            state.completion.selected - 1
                        };
                        state.completion_dirty = true;
                        redraw.write(RequestRedraw);
                    }
                    continue;
                }
                KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Tab if !cmd && !shift => {
                    if accept_selected_completion(&mut state, &mut project) {
                        redraw.write(RequestRedraw);
                        continue;
                    }
                }
                KeyCode::Escape => {
                    state.completion.close();
                    state.completion_dirty = true;
                    redraw.write(RequestRedraw);
                    continue;
                }
                _ => {}
            }
        }

        // Manual autocomplete trigger: Ctrl+Space (blocked in read-only buffers)
        if ctrl && ev.key_code == KeyCode::Space {
            if !read_only {
                explicit_trigger_completion = true;
            }
            continue;
        }

        // Format shortcut: Cmd/Ctrl + Shift + F (blocked in read-only buffers)
        if cmd && shift && ev.key_code == KeyCode::KeyF {
            if !read_only {
                format_active_code_buffer(&mut state, &mut project);
                redraw.write(RequestRedraw);
            }
            continue;
        }

        // Go to References shortcut: Shift + F12 (works in both editable and read-only buffers)
        if !cmd && !alt && shift && ev.key_code == KeyCode::F12 {
            if let Some(active_path) = state.active_file.clone()
                && state
                    .buffers
                    .get(&active_path)
                    .is_some_and(|b| b.kind == DocumentKind::Hks)
            {
                let cursor = state.buffers[&active_path].buffer.cursor;
                state.ensure_active_lsp_synced();
                let refs = state.service.find_references(&active_path, cursor);
                if !refs.is_empty() {
                    let sym = state
                        .service
                        .symbol_name_at(&active_path, cursor)
                        .unwrap_or_default();
                    state.references_popup.open_for(sym, active_path, refs);
                    state.completion.close();
                    state.hover.clear();
                    redraw.write(RequestRedraw);
                }
            }
            continue;
        }

        // Go to Definition shortcut: F12 (works in both editable and read-only buffers)
        if !cmd && !alt && !shift && ev.key_code == KeyCode::F12 {
            if let Some(active_path) = state.active_file.clone()
                && state
                    .buffers
                    .get(&active_path)
                    .is_some_and(|b| b.kind == DocumentKind::Hks)
            {
                let cursor = state.buffers[&active_path].buffer.cursor;
                state.ensure_active_lsp_synced();
                if let Some(loc) = state.service.goto_definition(&active_path, cursor) {
                    jump_to_navigation_location(&mut state, &mut project, &loc);
                    redraw.write(RequestRedraw);
                }
            }
            continue;
        }

        // Save shortcut: Cmd/Ctrl + S (flush debounced .hks/.hson edits & atomically save project)
        if cmd && ev.key_code == KeyCode::KeyS {
            state.flush_pending_edits(&mut project);
            if let Err(err) = state.flush_dirty_hson_to_project(&mut project) {
                project.log_error(err);
                project.open_logs_drawer();
                project.bump();
                redraw.write(RequestRedraw);
                continue;
            }
            if let Err(err) = state.save_dirty_hson_buffers(&mut project) {
                project.log_error(err);
                project.open_logs_drawer();
                project.bump();
                redraw.write(RequestRedraw);
                continue;
            }
            if project.has_unsaved_changes()
                && let Err(err) = project.save_all_dirty()
            {
                project.log_error(err);
                project.open_logs_drawer();
                project.bump();
            }
            state.sync_all_hson_saved_state_from_project(&project);
            redraw.write(RequestRedraw);
            continue;
        }

        // Switch workspace tabs even while editor has focus (Cmd+1..4)
        if cmd && !shift && !alt {
            match ev.key_code {
                KeyCode::Digit1
                | KeyCode::Digit2
                | KeyCode::Digit3
                | KeyCode::Digit4 => continue,
                _ => {}
            }
        }

        match ev.key_code {
            KeyCode::KeyA if cmd && !alt => {
                if let Some((_, entry)) = state.active_entry_mut() {
                    entry.buffer.select_all();
                    moved_cursor = true;
                    state.completion.close();
                }
            }
            KeyCode::KeyC if cmd && !alt => {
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
            }
            KeyCode::KeyX if cmd && !alt => {
                if !read_only
                    && let Some((_, entry)) = state.active_entry_mut()
                {
                    if let Some(sel) = entry.buffer.selected_text() {
                        let _ = clipboard.set_text(sel.to_string());
                        entry.buffer.backspace();
                        mutated_text = true;
                    } else {
                        let (line, _) = entry.buffer.offset_to_line_col(entry.buffer.cursor);
                        let line_text = format!("{}\n", entry.buffer.line_str(line));
                        let _ = clipboard.set_text(line_text);
                        entry.buffer.select_line_at(entry.buffer.cursor);
                        entry.buffer.backspace();
                        mutated_text = true;
                    }
                }
            }
            KeyCode::KeyV if cmd && !alt => {
                if !read_only {
                    let mut read = clipboard.fetch_text();
                    match read.poll_result() {
                        Some(Ok(text)) => {
                            if let Some((_, entry)) = state.active_entry_mut() {
                                entry.buffer.insert_text(&text);
                                mutated_text = true;
                            }
                        }
                        None => {
                            state.pending_paste = Some(read);
                        }
                        Some(Err(_)) => {}
                    }
                }
            }
            KeyCode::KeyZ if cmd && !alt => {
                if !read_only
                    && let Some((_, entry)) = state.active_entry_mut()
                {
                    let ok = if shift {
                        entry.buffer.redo()
                    } else {
                        entry.buffer.undo()
                    };
                    if ok {
                        mutated_text = true;
                    }
                }
            }
            KeyCode::KeyY if cmd && !alt => {
                if !read_only
                    && let Some((_, entry)) = state.active_entry_mut()
                    && entry.buffer.redo()
                {
                    mutated_text = true;
                }
            }
            KeyCode::Slash if cmd && !alt => {
                if !read_only
                    && let Some((_, entry)) = state.active_entry_mut()
                {
                    entry.buffer.toggle_line_comment();
                    mutated_text = true;
                }
            }
            KeyCode::ArrowLeft => {
                state.preferred_wrap_x = None;
                if let Some((_, entry)) = state.active_entry_mut() {
                    if is_mac && cmd {
                        entry.buffer.move_line_start(shift);
                    } else if word_mod {
                        entry.buffer.move_word_left(shift);
                    } else {
                        entry.buffer.move_left(shift);
                    }
                    moved_cursor = true;
                    state.completion.close();
                }
            }
            KeyCode::ArrowRight => {
                state.preferred_wrap_x = None;
                if let Some((_, entry)) = state.active_entry_mut() {
                    if is_mac && cmd {
                        entry.buffer.move_line_end(shift);
                    } else if word_mod {
                        entry.buffer.move_word_right(shift);
                    } else {
                        entry.buffer.move_right(shift);
                    }
                    moved_cursor = true;
                    state.completion.close();
                }
            }
            KeyCode::ArrowUp => {
                if is_mac && cmd {
                    state.preferred_wrap_x = None;
                    if let Some((_, entry)) = state.active_entry_mut() {
                        entry.buffer.move_doc_start(shift);
                    }
                } else if state.word_wrap {
                    move_caret_visual_vertical(&mut state, -1, shift, &q_line_layouts);
                } else if let Some((_, entry)) = state.active_entry_mut() {
                    entry.buffer.move_up(shift);
                }
                moved_cursor = true;
            }
            KeyCode::ArrowDown => {
                if is_mac && cmd {
                    state.preferred_wrap_x = None;
                    if let Some((_, entry)) = state.active_entry_mut() {
                        entry.buffer.move_doc_end(shift);
                    }
                } else if state.word_wrap {
                    move_caret_visual_vertical(&mut state, 1, shift, &q_line_layouts);
                } else if let Some((_, entry)) = state.active_entry_mut() {
                    entry.buffer.move_down(shift);
                }
                moved_cursor = true;
            }
            KeyCode::Home => {
                state.preferred_wrap_x = None;
                if let Some((_, entry)) = state.active_entry_mut() {
                    if cmd {
                        entry.buffer.move_doc_start(shift);
                    } else {
                        entry.buffer.move_line_start(shift);
                    }
                    moved_cursor = true;
                    state.completion.close();
                }
            }
            KeyCode::End => {
                state.preferred_wrap_x = None;
                if let Some((_, entry)) = state.active_entry_mut() {
                    if cmd {
                        entry.buffer.move_doc_end(shift);
                    } else {
                        entry.buffer.move_line_end(shift);
                    }
                    moved_cursor = true;
                    state.completion.close();
                }
            }
            KeyCode::PageUp => {
                state.preferred_wrap_x = None;
                if let Some((_, entry)) = state.active_entry_mut() {
                    entry.buffer.page_move(-20, shift);
                    moved_cursor = true;
                    state.completion.close();
                }
            }
            KeyCode::PageDown => {
                state.preferred_wrap_x = None;
                if let Some((_, entry)) = state.active_entry_mut() {
                    entry.buffer.page_move(20, shift);
                    moved_cursor = true;
                    state.completion.close();
                }
            }
            KeyCode::Backspace => {
                if !read_only
                    && let Some((_, entry)) = state.active_entry_mut()
                {
                    if word_mod {
                        entry.buffer.backspace_word();
                    } else if shift {
                        entry.buffer.backspace();
                    } else {
                        entry.buffer.smart_backspace();
                    }
                    mutated_text = true;
                }
            }
            KeyCode::Delete => {
                if !read_only
                    && let Some((_, entry)) = state.active_entry_mut()
                {
                    if word_mod {
                        entry.buffer.delete_word();
                    } else {
                        entry.buffer.delete();
                    }
                    mutated_text = true;
                }
            }
            KeyCode::Enter | KeyCode::NumpadEnter if !cmd => {
                if !read_only
                    && let Some((_, entry)) = state.active_entry_mut()
                {
                    entry.buffer.insert_newline_auto_indent();
                    mutated_text = true;
                    state.completion.close();
                }
            }
            KeyCode::Tab if !cmd => {
                if !read_only
                    && let Some((_, entry)) = state.active_entry_mut()
                {
                    if shift {
                        entry.buffer.unindent();
                    } else {
                        entry.buffer.indent_or_tab();
                    }
                    mutated_text = true;
                    state.completion.close();
                }
            }
            KeyCode::Escape => {
                if overlays
                    .as_deref()
                    .is_some_and(|stack| stack.escaped_this_frame || !stack.entries.is_empty())
                {
                    continue;
                }
                if state.context_menu.is_some() {
                    state.context_menu = None;
                    state.context_menu_dirty = true;
                    redraw.write(RequestRedraw);
                    continue;
                }
                if let Some((_, entry)) = state.active_entry_mut() {
                    if !entry.buffer.is_collapsed() {
                        let cur = entry.buffer.cursor;
                        entry.buffer.set_cursor(cur, false);
                        moved_cursor = true;
                    }
                }
                state.completion.close();
                state.hover.clear();
                state.completion_dirty = true;
            }
            _ if !cmd && !alt && !read_only => {
                let inserted = match &ev.logical_key {
                    Key::Space => Some(" ".to_string()),
                    Key::Character(c) => ev
                        .text
                        .as_deref()
                        .or(Some(c.as_str()))
                        .filter(|t| !t.is_empty() && !t.chars().all(char::is_control))
                        .map(str::to_string),
                    Key::Unidentified(_) => ev
                        .text
                        .as_deref()
                        .filter(|t| !t.is_empty() && !t.chars().all(char::is_control))
                        .map(str::to_string),
                    _ => None,
                };
                if let Some(txt) = inserted {
                    if let Some((_, entry)) = state.active_entry_mut() {
                        let mut chars = txt.chars();
                        let single_char = chars.next().filter(|_| chars.next().is_none());
                        if let Some(ch) = single_char
                            && matches!(ch, '(' | '[' | '{' | '"' | ')' | ']' | '}')
                        {
                            let cursor = entry.buffer.cursor;
                            let allow_auto_close =
                                !offset_in_comment_or_string(&entry.highlights, cursor);
                            entry
                                .buffer
                                .insert_char_with_auto_pairs(ch, allow_auto_close);
                        } else {
                            entry.buffer.insert_text(&txt);
                        }
                        mutated_text = true;
                        let in_destructure_line =
                            cursor_in_destructuring_import_line(entry.buffer.text(), entry.buffer.cursor);
                        let before_cursor = &entry.buffer.text()[..entry.buffer.cursor];
                        let just_opened_interp = txt == "{" && before_cursor.ends_with("${");
                        let just_opened_family_quote =
                            txt == "\"" && before_cursor.ends_with("#family(\"");
                        let trigger = txt == "."
                            || txt == "@"
                            || txt == "#"
                            || txt == "$"
                            || just_opened_interp
                            || just_opened_family_quote
                            || (in_destructure_line && (txt == "," || txt == "{" || txt == " "))
                            || txt
                                .chars()
                                .last()
                                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
                        if trigger {
                            auto_trigger_completion = true;
                        } else {
                            auto_trigger_completion = false;
                            explicit_trigger_completion = false;
                            state.completion.close();
                        }
                    }
                }
            }
            _ => {}
        }
    }

    if mutated_text {
        state.preferred_wrap_x = None;
        state.hover.clear();
        after_buffer_mutated(
            &mut state,
            &mut project,
            auto_trigger_completion,
            explicit_trigger_completion,
        );
        ensure_caret_in_view(&mut state, &q_vp, &q_line_layouts);
        redraw.write(RequestRedraw);
    } else if moved_cursor {
        state.reset_caret_blink();
        ensure_caret_in_view(&mut state, &q_vp, &q_line_layouts);
        state.overlay_dirty = true;
        state.completion_dirty = true;
        redraw.write(RequestRedraw);
    } else if explicit_trigger_completion {
        refresh_lsp_completions(&mut state, true);
        redraw.write(RequestRedraw);
    }
}

pub(super) fn poll_pending_clipboard_paste(
    mut project: ResMut<EditorProject>,
    mut state: ResMut<ScriptEditorState>,
    q_vp: Query<(&ComputedNode, &UiGlobalTransform), With<CodeEditorTextViewport>>,
    q_line_layouts: Query<(&ComputedTextBlock, &TextLayoutInfo), With<CodeEditorLineText>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Some(mut read) = state.pending_paste.take() else {
        return;
    };
    match read.poll_result() {
        Some(Ok(text)) => {
            if state.is_active_read_only() {
                return;
            }
            if let Some((_, entry)) = state.active_entry_mut() {
                entry.buffer.insert_text(&text);
            }
            after_buffer_mutated(&mut state, &mut project, false, false);
            ensure_caret_in_view(&mut state, &q_vp, &q_line_layouts);
            redraw.write(RequestRedraw);
        }
        Some(Err(_)) => {}
        None => {
            state.pending_paste = Some(read);
            redraw.write(RequestRedraw);
        }
    }
}

pub(super) fn after_buffer_mutated(
    state: &mut ScriptEditorState,
    project: &mut EditorProject,
    auto_trigger_completion: bool,
    explicit_trigger_completion: bool,
) {
    let Some(path) = state.active_file.clone() else {
        return;
    };
    let (kind, was_dirty, now_dirty, text_len) = {
        let Some(entry) = state.buffers.get_mut(&path) else {
            return;
        };
        if entry.read_only {
            return;
        }
        let was_dirty = entry.dirty;
        if entry.kind == DocumentKind::Hson {
            entry.dirty = entry.buffer.text() != entry.disk_source;
        } else {
            entry.dirty = true;
        }
        entry.project_synced = false;
        (entry.kind, was_dirty, entry.dirty, entry.buffer.text().len())
    };

    // Two-tier fast keystroke path:
    // - Small files (<= 8 KB): parse & highlight immediately via single-pass `update_for_editor`.
    // - Large files (> 8 KB): skip full AST parse on keystroke; viewport renderer uses fast
    //   lexer-only `highlight_range` (< 0.05 ms), and full AST/diagnostics run after a short pause.
    let mut diag_counts_changed = false;
    if text_len <= LARGE_SCRIPT_FAST_PATH_BYTES {
        let text = state.buffers[&path].buffer.text().to_string();
        let mod_name = (kind == DocumentKind::Hks)
            .then(|| canonical_module_name(&path))
            .flatten();
        let snap = state
            .service
            .update_for_editor(&path, kind, mod_name.as_deref(), &text);
        let new_diags = snap.diagnostics.clone();
        let new_templates = snap.text_templates.clone();
        let new_inlay_hints = snap.inlay_hints.clone();
        let new_highlights = if kind == DocumentKind::Hks {
            overlay_template_highlights(&text, snap.highlights.clone(), &new_templates)
        } else {
            snap.highlights.clone()
        };
        if let Some(entry) = state.buffers.get_mut(&path) {
            let old_counts = diag_error_warn_counts(&entry.diagnostics);
            let new_counts = diag_error_warn_counts(&new_diags);
            diag_counts_changed = old_counts != new_counts;
            entry.diagnostics = new_diags;
            entry.highlights = new_highlights;
            entry.text_templates = new_templates;
            entry.set_synced_inlay_hints(new_inlay_hints);
            entry.lsp_synced = true;
            entry.diag_revision = entry.diag_revision.wrapping_add(1);
        }
        state.pending_lsp_refresh = None;
    } else {
        if let Some(entry) = state.buffers.get_mut(&path) {
            entry.lsp_synced = false;
            entry.adjust_inlay_hints_to_current_text();
        }
        state.pending_lsp_refresh = Some(LSP_DEBOUNCE_SECS);
    }

    // Defer syncing `.hks` edits back to `EditorProject` (which bumps `project.revision` and
    // triggers Story/Graph/Inspector observers) until typing pauses, leaving the tab, or saving.
    // For `.hson`, synchronize working copy & dirty status immediately into `EditorProject` so
    // Hub leave-guards, VFS overlays, and Leave-and-Save always observe unsaved `.hson` drafts!
    if kind == DocumentKind::Hks {
        state.pending_project_refresh = Some(PROJECT_SYNC_DEBOUNCE_SECS);
    } else if let Err(err) = state.sync_hson_edit_to_project(project, &path) {
        project.log_error(err);
        project.bump();
    } else {
        state.pending_project_refresh = Some(PROJECT_SYNC_DEBOUNCE_SECS);
    }

    state.reset_caret_blink();
    state.content_dirty = true;
    state.overlay_dirty = true;
    // Rebuild Tab Bar / File Tree when clean<->dirty flips or diagnostic counts change!
    if was_dirty != now_dirty {
        state.tabs_dirty = true;
        state.tree_dirty = true;
    } else if diag_counts_changed {
        state.tree_dirty = true;
    }

    if explicit_trigger_completion {
        refresh_lsp_completions(state, true);
    } else if auto_trigger_completion || state.completion.open {
        refresh_lsp_completions(state, false);
    } else {
        state.completion_dirty = true;
    }
}

/// Fast lightweight write-back to `EditorProject::documents` without rebuilding the story graph
/// on every keystroke; debounced graph/compiler diagnostics run after typing pauses.
pub(super) fn sync_edit_to_project(project: &mut EditorProject, path: &str, text: &str) -> bool {
    if let Some(doc) = project.documents.get_mut(path)
        && doc.source != text
    {
        doc.source = text.to_string();
        doc.source_generation = doc.source_generation.wrapping_add(1);
        doc.dirty = doc.source != doc.disk_source;
        doc.parsed = false;
        project.mark_draft_dirty();
        project.revision = project.revision.wrapping_add(1);
        project.content_revision = project.content_revision.wrapping_add(1);
        return true;
    }
    false
}

pub(super) fn move_caret_visual_vertical(
    state: &mut ScriptEditorState,
    dir: i32,
    extend_selection: bool,
    q_line_layouts: &Query<(&ComputedTextBlock, &TextLayoutInfo), With<CodeEditorLineText>>,
) {
    let Some(active_path) = state.active_file.clone() else {
        return;
    };
    let cell_w = state.cell_width;
    let prev_pref_x = state.preferred_wrap_x;
    let mut next_pref_x = prev_pref_x;

    let pool = &state.viewport_pool;
    if let Some(entry) = state.buffers.get_mut(&active_path) {
        if !extend_selection && !entry.buffer.is_collapsed() {
            if dir < 0 {
                entry.buffer.move_up(false);
            } else {
                entry.buffer.move_down(false);
            }
            state.preferred_wrap_x = None;
            return;
        }
        let line_count = entry.buffer.line_count();
        if line_count == 0 {
            return;
        }
        let (cur_line, _) = entry.buffer.offset_to_line_col(entry.buffer.cursor);
        let line_r = entry.buffer.line_range(cur_line);
        let cursor_rel = entry.buffer.cursor.saturating_sub(line_r.start);
        let (cur_x, cur_sub, _) = measure_line_byte_pos(
            cur_line,
            cursor_rel,
            ByteAffinity::Caret,
            entry,
            pool,
            q_line_layouts,
            cell_w,
        );
        let target_x = prev_pref_x.unwrap_or(cur_x);
        next_pref_x = Some(target_x);

        let cur_total_subs = entry.line_visual_rows(cur_line);
        let next_offset = if dir < 0 {
            if cur_sub > 0 {
                hit_test_line_xy(
                    cur_line,
                    target_x,
                    cur_sub - 1,
                    entry,
                    pool,
                    q_line_layouts,
                    cell_w,
                )
            } else if cur_line > 0 {
                let prev_line = cur_line - 1;
                let prev_sub = entry.line_visual_rows(prev_line).saturating_sub(1);
                hit_test_line_xy(
                    prev_line,
                    target_x,
                    prev_sub,
                    entry,
                    pool,
                    q_line_layouts,
                    cell_w,
                )
            } else {
                0
            }
        } else if cur_sub + 1 < cur_total_subs {
            hit_test_line_xy(
                cur_line,
                target_x,
                cur_sub + 1,
                entry,
                pool,
                q_line_layouts,
                cell_w,
            )
        } else if cur_line + 1 < line_count {
            hit_test_line_xy(
                cur_line + 1,
                target_x,
                0,
                entry,
                pool,
                q_line_layouts,
                cell_w,
            )
        } else {
            entry.buffer.text().len()
        };
        entry.buffer.set_cursor(next_offset, extend_selection);
    }
    state.preferred_wrap_x = next_pref_x;
}

pub(super) fn ensure_caret_in_view(
    state: &mut ScriptEditorState,
    q_vp: &Query<(&ComputedNode, &UiGlobalTransform), With<CodeEditorTextViewport>>,
    q_line_layouts: &Query<(&ComputedTextBlock, &TextLayoutInfo), With<CodeEditorLineText>>,
) {
    let Ok((vp_computed, _)) = q_vp.single() else {
        return;
    };
    let inv = vp_computed.inverse_scale_factor();
    let vp_w = (vp_computed.size().x * inv).max(120.0);
    let vp_h = (vp_computed.size().y * inv).max(80.0);
    let cell_w = state.cell_width;
    let wide_w = state.wide_cell_width;
    let word_wrap = state.word_wrap;
    let wrap_w = (vp_w - CODE_PAD_X * 2.0).max(60.0);

    let mut scrolled = false;
    if let Some(active_path) = state.active_file.clone() {
        let pool = &state.viewport_pool;
        if let Some(entry) = state.buffers.get_mut(&active_path) {
            entry.sync_wrap_estimates(word_wrap, wrap_w, cell_w, wide_w);
            let (line, _) = entry.buffer.offset_to_line_col(entry.buffer.cursor);
            let line_r = entry.buffer.line_range(line);
            let cursor_rel = entry.buffer.cursor.saturating_sub(line_r.start);
            let (caret_doc_x, caret_sub_row, _) = measure_line_byte_pos(
                line,
                cursor_rel,
                ByteAffinity::Caret,
                entry,
                pool,
                q_line_layouts,
                cell_w,
            );
            let caret_y = entry.line_top_doc_y(line) + caret_sub_row as f32 * CODE_LINE_HEIGHT;
            let caret_x = CODE_PAD_X + caret_doc_x;

            let margin_y = CODE_LINE_HEIGHT * 2.0;
            if caret_y - entry.scroll_y < CODE_PAD_Y {
                entry.scroll_y = (caret_y - CODE_PAD_Y).max(0.0);
                scrolled = true;
            } else if caret_y + CODE_LINE_HEIGHT - entry.scroll_y > vp_h - margin_y {
                entry.scroll_y = (caret_y + CODE_LINE_HEIGHT - vp_h + margin_y).max(0.0);
                scrolled = true;
            }

            if word_wrap {
                if entry.scroll_x != 0.0 {
                    entry.scroll_x = 0.0;
                    scrolled = true;
                }
            } else {
                let max_line_px =
                    compute_max_line_px(entry, cell_w, pool, q_line_layouts).max(caret_doc_x);
                let (_, max_scroll_x) = compute_horizontal_scroll_metrics(max_line_px, vp_w);
                let margin_x = 40.0;
                if caret_x - entry.scroll_x < CODE_PAD_X {
                    entry.scroll_x = (caret_x - CODE_PAD_X).clamp(0.0, max_scroll_x);
                    scrolled = true;
                } else if caret_x - entry.scroll_x > vp_w - margin_x {
                    entry.scroll_x = (caret_x - vp_w + margin_x).clamp(0.0, max_scroll_x);
                    scrolled = true;
                } else if entry.scroll_x > max_scroll_x {
                    entry.scroll_x = max_scroll_x;
                    scrolled = true;
                }
            }
        }
    }
    if scrolled {
        state.hover.clear();
        state.content_dirty = true;
    }
}

pub(super) fn tick_caret_blink_and_debounce(
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    time: Res<Time<Real>>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<ScriptEditorState>,
    mut q_caret: Query<&mut Node, With<CodeEditorCaretNode>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if *workspace_tab != WorkbenchWorkspaceTab::Script {
        return;
    }
    let dt = time.delta_secs().min(0.1);

    // 1. Debounced full LSP AST/diagnostics refresh after rapid typing on large scripts.
    if let Some(remaining) = state.pending_lsp_refresh {
        let next = remaining - dt;
        if next <= 0.0 {
            state.ensure_active_lsp_synced();
            redraw.write(RequestRedraw);
        } else {
            state.pending_lsp_refresh = Some(next);
        }
    }

    // 2. Debounced project document flush & graph rebuild after editing pauses.
    if let Some(remaining) = state.pending_project_refresh {
        let next = remaining - dt;
        if next <= 0.0 {
            state.flush_pending_edits(&mut project);
        } else {
            state.pending_project_refresh = Some(next);
        }
    }

    if state.last_focus_active && state.active_file.is_some() {
        state.caret_blink_timer += dt;
        if state.caret_blink_timer >= 0.55 {
            state.caret_blink_timer = 0.0;
            state.caret_visible = !state.caret_visible;
            if let Ok(mut caret) = q_caret.single_mut() {
                caret.display = if state.caret_visible {
                    Display::Flex
                } else {
                    Display::None
                };
            }
            redraw.write(RequestRedraw);
        }
    }
}
