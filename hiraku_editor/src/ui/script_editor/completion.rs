use super::components::{
    CodeEditorCompletionPopup, CodeEditorCompletionRow, CodeEditorLineText, CodeEditorTextViewport,
};
use super::keyboard_ime::after_buffer_mutated;
use super::state::ScriptEditorState;
use super::template_support::{complete_in_template, cursor_has_template_completion_trigger};
use super::text_layout::{ByteAffinity, measure_line_byte_pos};
use super::{CODE_GUTTER_WIDTH, CODE_LINE_HEIGHT, CODE_PAD_X, MAX_AUTOCOMPLETE_VISIBLE};
use crate::layout::WorkbenchWorkspaceTab;
use crate::model::EditorProject;
use crate::model::code_buffer::clamp_to_char_boundary;
use crate::theme::colors;
use bevy::feathers::constants::fonts;
use bevy::picking::cursor::EntityCursor;
use bevy::prelude::{
    AlignItems, BackgroundColor, BorderRadius, Children, Color, Commands, CommandsSceneExt,
    ComputedNode, Display, Entity, EntityEvent, FlexDirection, FontSize, JustifyContent,
    MessageWriter, Node, On, Pickable, PointerButton, PointerPress, Query, Res, ResMut, Text,
    TextColor, TextFont, TextLayout, UiRect, With, bsn, on, percent, px,
};
use bevy::text::{ComputedTextBlock, FontSourceTemplate, TextLayoutInfo};
use bevy::window::{RequestRedraw, SystemCursorIcon};
use hiraku_lsp::{CompletionKind, DocumentKind, HighlightKind, HighlightToken, highlight_range};

pub(super) fn refresh_lsp_completions(state: &mut ScriptEditorState, allow_empty_prefix: bool) {
    if state.is_active_read_only() {
        state.completion.close();
        state.completion_dirty = true;
        return;
    }
    let Some(path) = state.active_file.clone() else {
        state.completion.close();
        state.completion_dirty = true;
        return;
    };
    let Some((
        kind,
        cursor,
        text_len,
        prev_char,
        just_opened_interp,
        maybe_template_or_interp_trigger,
        in_string_or_comment,
        in_destructure,
        lsp_synced,
    )) = state.buffers.get(&path).map(|e| {
        let text = e.buffer.text();
        let c = clamp_to_char_boundary(text, e.buffer.cursor);
        let prev = text[..c].chars().next_back();
        let line_start = text[..c].rfind('\n').map_or(0, |i| i + 1);
        let before_line = &text[line_start..c];
        let just_interp = before_line.ends_with("${") || before_line.ends_with('$');
        let maybe_embedded = just_interp
            || prev == Some('#')
            || before_line.contains('$')
            || before_line.contains('#');
        let in_lit = if e.lsp_synced {
            cursor_in_string_or_comment(text, &e.highlights, c)
        } else {
            // Fast local range lex for string/comment detection without parsing the whole file.
            let local_tokens = highlight_range(text, c.saturating_sub(256)..c.saturating_add(64));
            cursor_in_string_or_comment(text, &local_tokens, c)
        };
        let in_destr = cursor_in_destructuring_import_line(text, c);
        (
            e.kind,
            c,
            text.len(),
            prev,
            just_interp,
            maybe_embedded,
            in_lit,
            in_destr,
            e.lsp_synced,
        )
    }) else {
        state.completion.close();
        state.completion_dirty = true;
        return;
    };
    if kind != DocumentKind::Hks || cursor > text_len {
        state.completion.close();
        state.completion_dirty = true;
        return;
    }

    let preliminary_trigger = matches!(prev_char, Some('.') | Some('@') | Some('#') | Some('$'))
        || just_opened_interp
        || in_destructure;
    // On very large files (> 8 KB) during rapid typing, only synchronously parse for completion
    // on explicit `Ctrl+Space`, after `.` / `@` / `#` / `${`, inside `let .{ ... } =`, or when
    // popup is open; ordinary identifier typing on huge files waits for the 160ms LSP debounce!
    if !lsp_synced {
        if allow_empty_prefix || preliminary_trigger || state.completion.open {
            state.ensure_active_lsp_synced();
        } else if in_string_or_comment && !maybe_template_or_interp_trigger {
            state.completion.close();
            state.completion_dirty = true;
            return;
        } else {
            return;
        }
    }

    let in_template_trigger = state.buffers.get(&path).is_some_and(|e| {
        cursor_has_template_completion_trigger(e.buffer.text(), cursor, &e.text_templates)
    });
    let in_interp = state.service.interpolation_at(&path, cursor).is_some() || just_opened_interp;
    if !allow_empty_prefix && in_string_or_comment && !in_interp && !in_template_trigger {
        state.completion.close();
        state.completion_dirty = true;
        return;
    }

    let after_trigger = preliminary_trigger || in_template_trigger;

    let template_ctx = state
        .buffers
        .get(&path)
        .map(|entry| (entry.buffer.text().to_string(), entry.text_templates.clone()));
    let template_items = template_ctx.and_then(|(text, templates)| {
        complete_in_template(
            &text,
            cursor,
            &templates,
            &mut state.service,
            &path,
            &state.project_fonts,
        )
    });
    let items = match template_items {
        Some(items) => items,
        None => state.service.complete(&path, cursor),
    };
    if items.is_empty() {
        state.completion.close();
        state.completion_dirty = true;
        return;
    }

    // Avoid popping up on empty whitespace unless explicitly requested or after a trigger.
    let has_typed_prefix = items
        .first()
        .is_some_and(|i| i.replacement.start < cursor);
    if !allow_empty_prefix && !has_typed_prefix && !after_trigger {
        state.completion.close();
        state.completion_dirty = true;
        return;
    }

    state.completion.open = true;
    state.completion.selected = state
        .completion
        .selected
        .min(items.len().saturating_sub(1));
    state.completion.items = items;
    state.completion.anchor_byte = cursor;
    state.completion_dirty = true;
}

pub(super) fn cursor_in_destructuring_import_line(text: &str, cursor: usize) -> bool {
    let c = clamp_to_char_boundary(text, cursor);
    let line_start = text[..c].rfind('\n').map_or(0, |i| i + 1);
    let line_end = text[c..].find('\n').map_or(text.len(), |i| c + i);
    let before = &text[line_start..c];
    let after = &text[c..line_end];
    before.contains("let .{") && !before.contains('}') && after.contains("} =")
}

pub(super) fn accept_selected_completion(
    state: &mut ScriptEditorState,
    project: &mut EditorProject,
) -> bool {
    if state.is_active_read_only() || !state.completion.open || state.completion.items.is_empty() {
        state.completion.close();
        return false;
    }
    let idx = state
        .completion
        .selected
        .min(state.completion.items.len() - 1);
    let item = state.completion.items[idx].clone();
    state.completion.close();
    if let Some((_, entry)) = state.active_entry_mut() {
        let extra: Vec<(std::ops::Range<usize>, &str)> = item
            .additional_edits
            .iter()
            .map(|e| (e.span.start..e.span.end, e.new_text.as_str()))
            .collect();
        entry.buffer.apply_completion_edits(
            item.replacement.start..item.replacement.end,
            &item.insert_text,
            &extra,
        );
    }
    after_buffer_mutated(state, project, false, false);
    true
}

pub(super) fn cursor_in_string_or_comment(
    text: &str,
    highlights: &[HighlightToken],
    cursor: usize,
) -> bool {
    // O(log N) binary search to the first highlight token whose `span.end >= cursor`.
    let first = highlights.partition_point(|t| t.span.end < cursor);
    for tok in &highlights[first..] {
        if tok.span.start >= cursor {
            break;
        }
        match tok.kind {
            HighlightKind::Comment => {
                if cursor <= tok.span.end {
                    return true;
                }
            }
            HighlightKind::String => {
                if cursor < tok.span.end {
                    return true;
                }
                // Unclosed string literal (still being typed) ends at cursor without closing quote.
                if cursor == tok.span.end {
                    let slice = &text[tok.span.start..tok.span.end];
                    let closed = slice.len() >= 2
                        && ((slice.starts_with('"')
                            && slice.ends_with('"')
                            && !slice.ends_with("\\\""))
                            || (slice.starts_with('\'')
                                && slice.ends_with('\'')
                                && !slice.ends_with("\\'")));
                    if !closed {
                        return true;
                    }
                }
            }
            _ => {}
        }
    }
    false
}

pub(super) fn on_completion_row_press(
    mut press: On<PointerPress>,
    q: Query<&CodeEditorCompletionRow>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<ScriptEditorState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(row) = q.get(press.event_target()) {
        state.completion.selected = row.0;
        accept_selected_completion(&mut state, &mut project);
        redraw.write(RequestRedraw);
        press.propagate(false);
    }
}

// ---------------------------------------------------------------------------
// LSP Autocomplete Popup Renderer
// ---------------------------------------------------------------------------

pub(super) fn completion_kind_badge(kind: CompletionKind) -> (&'static str, Color) {
    match kind {
        CompletionKind::Function => ("fn", colors::SYN_FUNCTION),
        CompletionKind::Variable => ("var", colors::SYN_VARIABLE),
        CompletionKind::Type => ("typ", colors::SYN_TYPE),
        CompletionKind::Module => ("mod", colors::SYN_MODULE),
        CompletionKind::Keyword => ("kw", colors::SYN_KEYWORD),
        CompletionKind::Field => ("fld", colors::SYN_PROPERTY),
    }
}

pub(super) fn rebuild_code_completion_popup(
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    mut state: ResMut<ScriptEditorState>,
    q_vp: Query<&ComputedNode, With<CodeEditorTextViewport>>,
    q_line_layouts: Query<(&ComputedTextBlock, &TextLayoutInfo), With<CodeEditorLineText>>,
    mut q_popup: Query<(Entity, &mut Node), With<CodeEditorCompletionPopup>>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    if !state.completion_dirty {
        return;
    }
    state.completion_dirty = false;

    let Ok((popup_ent, mut popup_node)) = q_popup.single_mut() else {
        return;
    };
    commands.entity(popup_ent).despawn_children();

    if *workspace_tab != WorkbenchWorkspaceTab::Script
        || !state.completion.open
        || state.completion.items.is_empty()
    {
        popup_node.display = Display::None;
        return;
    }

    let Some((_, entry)) = state.active_entry() else {
        popup_node.display = Display::None;
        return;
    };

    let (vp_w, vp_h) = q_vp
        .single()
        .map(|c| {
            let inv = c.inverse_scale_factor();
            (c.size().x * inv, c.size().y * inv)
        })
        .unwrap_or((800.0, 500.0));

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
    let caret_x = CODE_GUTTER_WIDTH + CODE_PAD_X + caret_doc_x - entry.scroll_x;
    let caret_y = entry.line_top_doc_y(line)
        + (caret_sub_row as f32 + 1.0) * CODE_LINE_HEIGHT
        - entry.scroll_y;
    let visible_count = state.completion.items.len().min(MAX_AUTOCOMPLETE_VISIBLE);
    let est_h = visible_count as f32 * 23.0 + 8.0;

    let left_px = caret_x.clamp(CODE_GUTTER_WIDTH + 4.0, (CODE_GUTTER_WIDTH + vp_w - 300.0).max(CODE_GUTTER_WIDTH + 4.0));
    let top_px = if caret_y + est_h > vp_h && caret_y - CODE_LINE_HEIGHT - est_h > 4.0 {
        caret_y - CODE_LINE_HEIGHT - est_h
    } else {
        caret_y.clamp(4.0, (vp_h - est_h).max(4.0))
    };

    popup_node.left = px(left_px);
    popup_node.top = px(top_px);
    popup_node.display = Display::Flex;

    let total = state.completion.items.len();
    let sel = state.completion.selected.min(total.saturating_sub(1));
    let start = if sel >= MAX_AUTOCOMPLETE_VISIBLE {
        sel + 1 - MAX_AUTOCOMPLETE_VISIBLE
    } else {
        0
    };
    let end = (start + MAX_AUTOCOMPLETE_VISIBLE).min(total);

    for idx in start..end {
        let item = &state.completion.items[idx];
        let is_selected = idx == sel;
        let (badge, badge_col) = completion_kind_badge(item.kind);
        let bg = if is_selected {
            colors::ROW_SELECTED_BG
        } else {
            Color::NONE
        };
        let label = item.label.clone();
        let detail = if item.detail.len() > 46 {
            format!("{}…", &item.detail[..clamp_to_char_boundary(&item.detail, 45)])
        } else {
            item.detail.clone()
        };
        let row = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    height: px(22),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    padding: UiRect::horizontal(px(6)),
                    column_gap: px(8),
                    border_radius: BorderRadius::all(px(3)),
                }
                CodeEditorCompletionRow(idx)
                BackgroundColor({bg})
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_completion_row_press)
                Children [
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(6),
                    }
                    Pickable::IGNORE
                    Children [
                        Text({badge.to_string()})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(10.0),
                        }
                        TextColor({badge_col})
                        Pickable::IGNORE
                        --
                        Text({label})
                        TextLayout::no_wrap()
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(11.5),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                        Pickable::IGNORE
                    ]
                    --
                    Text({detail})
                    TextLayout::no_wrap()
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(popup_ent).add_child(row);
    }
    redraw.write(RequestRedraw);
}
