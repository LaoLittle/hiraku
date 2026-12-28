use super::components::{
    CodeEditorHoverPopup, CodeEditorLineText, CodeEditorStatusHintsText,
    CodeEditorStatusHintsToggle, CodeEditorStatusLeft, CodeEditorStatusRight,
    CodeEditorTextViewport,
};
use super::explorer::active_palette;
use super::state::{CODE_HOVER_DWELL_SECS, HoverTargetKey, ScriptEditorState, StatusBarKey};
use super::template_support::hover_in_template;
use super::text_layout::{
    ByteAffinity, HoveredInlayHint, hit_test_inlay_hint_at_pointer, measure_line_byte_pos,
    measure_subrow_end_x, pointer_to_code_offset,
};
use super::{CODE_GUTTER_WIDTH, CODE_LINE_HEIGHT, CODE_PAD_X, CODE_PAD_Y};
use crate::layout::WorkbenchWorkspaceTab;
use crate::theme::{ThemeManager, colors};
use crate::ui::preferences::PreferencesPersistence;
use crate::ui::start_screen::HubState;
use bevy::feathers::constants::fonts;
use bevy::prelude::{
    BackgroundColor, BorderColor, Color, Commands, CommandsSceneExt, ComputedNode, Display, Entity,
    FontSize, MessageWriter, Node, On, Pickable, PointerButton, PointerPress, Query, Real, Res,
    ResMut, Text, TextColor, TextFont, Time, UiGlobalTransform, Vec2, Window, With, Without, bsn,
    percent, px,
};
use bevy::text::{ComputedTextBlock, FontSourceTemplate, TextLayoutInfo};
use bevy::window::{PrimaryWindow, RequestRedraw};
use hiraku_lsp::{
    Diagnostic, DocumentKind, HighlightKind, HighlightToken, HoverInfo, InlayHint, InlayHintKind,
    Severity,
};

// ---------------------------------------------------------------------------
// Hover Signature & Documentation Popup
// ---------------------------------------------------------------------------

pub(super) fn offset_in_comment_or_string(highlights: &[HighlightToken], offset: usize) -> bool {
    let idx = highlights.partition_point(|t| t.span.end <= offset);
    if let Some(tok) = highlights.get(idx)
        && offset > tok.span.start
        && offset < tok.span.end
        && matches!(tok.kind, HighlightKind::Comment | HighlightKind::String)
    {
        return true;
    }
    false
}

pub(super) fn build_inlay_hint_hover_info(hint: &InlayHint, read_only: bool) -> HoverInfo {
    let signature = match hint.kind {
        InlayHintKind::Type => {
            let ty = hint
                .label
                .trim()
                .strip_prefix(':')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| hint.label.trim());
            format!("Type Hint: {ty}")
        }
        InlayHintKind::Parameter => {
            let param = hint
                .label
                .trim()
                .strip_suffix(':')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| hint.label.trim());
            format!("Parameter Hint: {param}")
        }
    };
    let mut doc_parts: Vec<String> = Vec::new();
    if let Some(tip) = hint.tooltip.as_deref()
        && !tip.trim().is_empty()
    {
        doc_parts.push(tip.trim().to_string());
    }
    if hint.insert_text.as_deref().is_some_and(|t| !t.is_empty()) && !read_only {
        doc_parts.push("Double-click to insert into source (or Alt+Click).".to_string());
    }
    let documentation = (!doc_parts.is_empty()).then(|| doc_parts.join("\n\n"));
    HoverInfo {
        signature,
        documentation,
        span: hiraku_script::span::Span {
            start: hint.offset,
            end: hint.offset,
        },
    }
}

enum ResolvedHoverTarget {
    InlayHint {
        rev: u64,
        inlay_rev: u64,
        lsp_synced: bool,
        read_only: bool,
        hit: HoveredInlayHint,
    },
    Token {
        rev: u64,
        offset: usize,
        word_range: std::ops::Range<usize>,
    },
}

#[allow(clippy::too_many_arguments)]
pub(super) fn update_code_editor_hover(
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    time: Res<Time<Real>>,
    windows: Query<&Window, With<PrimaryWindow>>,
    q_vp: Query<(&ComputedNode, &UiGlobalTransform), With<CodeEditorTextViewport>>,
    q_line_layouts: Query<(&ComputedTextBlock, &TextLayoutInfo), With<CodeEditorLineText>>,
    mut state: ResMut<ScriptEditorState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if *workspace_tab != WorkbenchWorkspaceTab::Script
        || state.completion.open
        || state.context_menu.is_some()
        || state.references_popup.open
        || state.mouse_selecting
        || state.dragging_vscroll
        || state.dragging_hscroll
        || state.dragging_minimap
        || state.dragging_splitter
    {
        if state.hover.active.is_some() || state.hover.pending_key.is_some() {
            state.hover.clear();
            redraw.write(RequestRedraw);
        }
        return;
    }

    let Some(active_path) = state.active_file.clone() else {
        state.hover.clear();
        return;
    };
    let Ok(win) = windows.single() else {
        return;
    };
    let Some(cursor_pos) = win.cursor_position() else {
        if state.hover.active.is_some() || state.hover.pending_key.is_some() {
            state.hover.clear();
            redraw.write(RequestRedraw);
        }
        return;
    };
    let Ok((vp_computed, vp_tf)) = q_vp.single() else {
        return;
    };

    let inv = vp_computed.inverse_scale_factor();
    let (_, _, center_phys) = vp_tf.to_scale_angle_translation();
    let half_phys = vp_computed.size() * 0.5;
    let vp_left = (center_phys.x - half_phys.x) * inv;
    let vp_top = (center_phys.y - half_phys.y) * inv;
    let vp_right = (center_phys.x + half_phys.x) * inv;
    let vp_bottom = (center_phys.y + half_phys.y) * inv;

    if cursor_pos.x < vp_left
        || cursor_pos.x > vp_right
        || cursor_pos.y < vp_top
        || cursor_pos.y > vp_bottom
    {
        if state.hover.active.is_some() || state.hover.pending_key.is_some() {
            state.hover.clear();
            redraw.write(RequestRedraw);
        }
        return;
    }

    // Compute exact hovered target (rendered inlay hint span OR underlying source token,
    // rejecting blank margin past end-of-line).
    let hit = {
        let Some(entry) = state.buffers.get(&active_path) else {
            return;
        };
        if entry.kind != DocumentKind::Hks {
            None
        } else {
            let local = cursor_pos - Vec2::new(vp_left, vp_top);
            let doc_x = local.x - CODE_PAD_X + entry.scroll_x;
            let doc_y = local.y - CODE_PAD_Y + entry.scroll_y;
            if doc_x < -2.0 || doc_y < 0.0 {
                None
            } else {
                let (line, sub_row) = entry.doc_y_to_line_and_subrow(doc_y);
                if line >= entry.buffer.line_count() {
                    None
                } else {
                    let line_r = entry.buffer.line_range(line);
                    let line_len = line_r.end.saturating_sub(line_r.start);
                    let wrap_w = ((vp_right - vp_left) - CODE_PAD_X * 2.0).max(60.0);
                    let line_end_x = measure_subrow_end_x(
                        line,
                        sub_row,
                        entry,
                        &state.viewport_pool,
                        &q_line_layouts,
                        state.cell_width,
                        wrap_w,
                    );
                    if (line_len == 0 && line_end_x <= 0.0) || doc_x > line_end_x + 6.0 {
                        None
                    } else if let Some(hit_hint) = hit_test_inlay_hint_at_pointer(
                        cursor_pos,
                        vp_computed,
                        vp_tf,
                        entry,
                        &state.viewport_pool,
                        &q_line_layouts,
                        state.cell_width,
                    ) {
                        Some(ResolvedHoverTarget::InlayHint {
                            rev: entry.buffer.revision(),
                            inlay_rev: entry.inlay_hints_rev,
                            lsp_synced: entry.lsp_synced,
                            read_only: entry.read_only,
                            hit: hit_hint,
                        })
                    } else if line_len == 0 {
                        None
                    } else {
                        let offset = pointer_to_code_offset(
                            cursor_pos,
                            vp_computed,
                            vp_tf,
                            entry,
                            &state.viewport_pool,
                            &q_line_layouts,
                            state.cell_width,
                        );
                        let word = entry.buffer.word_range_at(offset);
                        Some(ResolvedHoverTarget::Token {
                            rev: entry.buffer.revision(),
                            offset,
                            word_range: word,
                        })
                    }
                }
            }
        }
    };

    let Some(target) = hit else {
        if state.hover.active.is_some() || state.hover.pending_key.is_some() {
            state.hover.clear();
            redraw.write(RequestRedraw);
        }
        return;
    };

    let (rev, target_key) = match &target {
        ResolvedHoverTarget::InlayHint {
            rev,
            inlay_rev,
            hit,
            ..
        } => (
            *rev,
            HoverTargetKey::InlayHint {
                inlay_rev: *inlay_rev,
                hint_index: hit.hint_index,
            },
        ),
        ResolvedHoverTarget::Token {
            rev, word_range, ..
        } => (*rev, HoverTargetKey::Token(word_range.clone())),
    };

    // Keep current hover popup steady while pointer stays on the same resolved target.
    if let (Some(active), Some((af, ar))) = (&state.hover.active, &state.hover.active_file_rev)
        && *af == active_path
        && *ar == rev
    {
        match (&target, &state.hover.active_target) {
            (
                ResolvedHoverTarget::InlayHint { inlay_rev, hit, .. },
                Some(HoverTargetKey::InlayHint {
                    inlay_rev: active_inlay_rev,
                    hint_index: active_idx,
                }),
            ) if *inlay_rev == *active_inlay_rev && hit.hint_index == *active_idx => {
                return;
            }
            (
                ResolvedHoverTarget::Token { offset, .. },
                Some(HoverTargetKey::Token(_)),
            ) if *offset >= active.span.start && *offset <= active.span.end => {
                return;
            }
            _ => {}
        }
    }

    let key = (active_path.clone(), rev, target_key.clone());
    let now_secs = time.elapsed_secs_f64();
    if state.hover.pending_key.as_ref() != Some(&key) {
        state.hover.pending_key = Some(key);
        state.hover.started_at_secs = now_secs;
        state.hover.queried = false;
        if state.hover.active.is_some() {
            state.hover.active = None;
            state.hover.active_file_rev = None;
            state.hover.active_target = None;
            state.hover.dirty = true;
        }
        // Keep the reactive event loop waking during the short 280ms hover dwell.
        redraw.write(RequestRedraw);
        return;
    }

    if state.hover.queried {
        return;
    }

    if now_secs - state.hover.started_at_secs < CODE_HOVER_DWELL_SECS {
        redraw.write(RequestRedraw);
        return;
    }

    state.hover.queried = true;

    match target {
        ResolvedHoverTarget::InlayHint {
            rev,
            lsp_synced,
            read_only,
            hit,
            ..
        } => {
            let mut resolved_hint = Some(hit.hint.clone());
            let mut resolved_target_key = target_key;
            if !lsp_synced {
                state.ensure_active_lsp_synced();
                let rematched = state.buffers.get(&active_path).and_then(|entry| {
                    let (fresh_idx, fresh_hint) = entry
                        .inlay_hints
                        .iter()
                        .enumerate()
                        .find(|(_, h)| {
                            h.offset == hit.hint.offset
                                && h.kind == hit.hint.kind
                                && h.label == hit.hint.label
                        })?;
                    Some((
                        HoverTargetKey::InlayHint {
                            inlay_rev: entry.inlay_hints_rev,
                            hint_index: fresh_idx,
                        },
                        fresh_hint.clone(),
                    ))
                });
                if let Some((fresh_key, fresh_hint)) = rematched {
                    state.hover.pending_key =
                        Some((active_path.clone(), rev, fresh_key.clone()));
                    resolved_hint = Some(fresh_hint);
                    resolved_target_key = fresh_key;
                } else {
                    resolved_hint = None;
                }
            }
            if let Some(hint_to_show) = resolved_hint {
                let info = build_inlay_hint_hover_info(&hint_to_show, read_only);
                let anchor_px = if let Some(entry) = state.buffers.get(&active_path) {
                    Vec2::new(
                        CODE_GUTTER_WIDTH + CODE_PAD_X + hit.doc_x - entry.scroll_x,
                        entry.line_top_doc_y(hit.line)
                            + hit.sub_row as f32 * CODE_LINE_HEIGHT
                            - entry.scroll_y,
                    )
                } else {
                    Vec2::new(CODE_GUTTER_WIDTH + CODE_PAD_X, CODE_PAD_Y)
                };
                state.hover.active = Some(info);
                state.hover.active_file_rev = Some((active_path, rev));
                state.hover.active_target = Some(resolved_target_key);
                state.hover.anchor_px = anchor_px;
                state.hover.dirty = true;
                redraw.write(RequestRedraw);
            } else if state.hover.active.is_some() {
                state.hover.active = None;
                state.hover.active_file_rev = None;
                state.hover.active_target = None;
                state.hover.dirty = true;
                redraw.write(RequestRedraw);
            }
        }
        ResolvedHoverTarget::Token { rev, offset, .. } => {
            // Trigger LSP hover query (reusing cached SyntaxTree; zero re-parse when already synced).
            state.ensure_active_lsp_synced();
            let template_ctx = state
                .buffers
                .get(&active_path)
                .map(|entry| (entry.buffer.text().to_string(), entry.text_templates.clone()));
            let template_info = template_ctx.and_then(|(text, templates)| {
                hover_in_template(&text, offset, &templates, &mut state.service, &active_path)
            });
            let info = template_info.or_else(|| state.service.hover(&active_path, offset));
            if let Some(info) = info {
                let anchor_px = if let Some(entry) = state.buffers.get(&active_path) {
                    let (line, _) = entry.buffer.offset_to_line_col(info.span.start);
                    let line_r = entry.buffer.line_range(line);
                    let start_rel = info.span.start.saturating_sub(line_r.start);
                    let (tok_doc_x, tok_sub_row, _) = measure_line_byte_pos(
                        line,
                        start_rel,
                        ByteAffinity::AfterAll,
                        entry,
                        &state.viewport_pool,
                        &q_line_layouts,
                        state.cell_width,
                    );
                    Vec2::new(
                        CODE_GUTTER_WIDTH + CODE_PAD_X + tok_doc_x - entry.scroll_x,
                        entry.line_top_doc_y(line)
                            + tok_sub_row as f32 * CODE_LINE_HEIGHT
                            - entry.scroll_y,
                    )
                } else {
                    Vec2::new(CODE_GUTTER_WIDTH + CODE_PAD_X, CODE_PAD_Y)
                };
                state.hover.active = Some(info);
                state.hover.active_file_rev = Some((active_path, rev));
                state.hover.active_target = Some(target_key);
                state.hover.anchor_px = anchor_px;
                state.hover.dirty = true;
                redraw.write(RequestRedraw);
            } else if state.hover.active.is_some() {
                state.hover.active = None;
                state.hover.active_file_rev = None;
                state.hover.active_target = None;
                state.hover.dirty = true;
                redraw.write(RequestRedraw);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn rebuild_code_hover_popup(
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    theme_mgr: Option<Res<ThemeManager>>,
    mut state: ResMut<ScriptEditorState>,
    q_vp: Query<&ComputedNode, With<CodeEditorTextViewport>>,
    mut q_popup: Query<
        (Entity, &mut Node, &mut BackgroundColor, &mut BorderColor),
        With<CodeEditorHoverPopup>,
    >,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    if !state.hover.dirty {
        return;
    }
    state.hover.dirty = false;

    let Ok((popup_ent, mut popup_node, mut popup_bg, mut popup_border)) = q_popup.single_mut()
    else {
        return;
    };
    commands.entity(popup_ent).despawn_children();

    let Some(info) = (*workspace_tab == WorkbenchWorkspaceTab::Script)
        .then(|| state.hover.active.clone())
        .flatten()
    else {
        popup_node.display = Display::None;
        return;
    };

    let (bg_col, border_col, sig_col, doc_col, divider_col) = if let Some(tm) = theme_mgr.as_deref()
    {
        let p = &tm.active;
        let bg = if p.is_dark {
            Color::srgba(0.115, 0.124, 0.142, 0.98)
        } else {
            Color::srgba(0.985, 0.988, 0.995, 0.98)
        };
        (
            bg,
            p.row_selected_border,
            p.syn_function,
            p.text_primary,
            p.panel_border,
        )
    } else {
        (
            Color::srgba(0.115, 0.124, 0.142, 0.98),
            colors::ROW_SELECTED_BORDER,
            colors::SYN_FUNCTION,
            colors::TEXT_PRIMARY,
            colors::PANEL_BORDER,
        )
    };
    popup_bg.0 = bg_col;
    *popup_border = BorderColor::all(border_col);

    let (vp_w, vp_h) = q_vp
        .single()
        .map(|c| {
            let inv = c.inverse_scale_factor();
            (c.size().x * inv, c.size().y * inv)
        })
        .unwrap_or((800.0, 500.0));

    let doc_lines = info
        .documentation
        .as_deref()
        .map(|d| d.lines().map(|l| (l.len() / 56) + 1).sum::<usize>())
        .unwrap_or(0);
    let est_h = (36.0 + if doc_lines > 0 { 14.0 + doc_lines as f32 * 16.5 } else { 0.0 })
        .min(260.0);
    let est_w = 420.0f32.min(vp_w - 16.0).max(200.0);

    let anchor = state.hover.anchor_px;
    let left_px = anchor.x.clamp(
        CODE_GUTTER_WIDTH + 4.0,
        (CODE_GUTTER_WIDTH + vp_w - est_w - 8.0).max(CODE_GUTTER_WIDTH + 4.0),
    );
    // Prefer placing the hover card just above the token; flip below if near the top edge.
    let top_px = if anchor.y - est_h - 6.0 >= 6.0 {
        anchor.y - est_h - 6.0
    } else {
        (anchor.y + CODE_LINE_HEIGHT + 4.0).clamp(4.0, (vp_h - est_h).max(4.0))
    };

    popup_node.left = px(left_px);
    popup_node.top = px(top_px);
    popup_node.display = Display::Flex;

    let sig_ent = commands
        .spawn_scene(bsn! {
            Text({info.signature})
            TextFont {
                font: FontSourceTemplate::Handle(fonts::MONO),
                font_size: FontSize::Px(11.5),
            }
            TextColor({sig_col})
            Pickable::IGNORE
        })
        .id();
    commands.entity(popup_ent).add_child(sig_ent);

    if let Some(doc) = info.documentation
        && !doc.trim().is_empty()
    {
        let div_ent = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    height: px(1),
                    flex_shrink: 0.0,
                }
                BackgroundColor({divider_col})
                Pickable::IGNORE
            })
            .id();
        let doc_ent = commands
            .spawn_scene(bsn! {
                Text({doc})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(11.5),
                }
                TextColor({doc_col})
                Pickable::IGNORE
            })
            .id();
        commands.entity(popup_ent).add_child(div_ent);
        commands.entity(popup_ent).add_child(doc_ent);
    }

    redraw.write(RequestRedraw);
}

// ---------------------------------------------------------------------------
// Status Bar & Inlay Hints Quick Toggle Pill Sync
// ---------------------------------------------------------------------------

pub(super) fn on_code_status_hints_toggle_press(
    mut press: On<PointerPress>,
    mut hub: Option<ResMut<HubState>>,
    persistence: Option<Res<PreferencesPersistence>>,
    mut state: ResMut<ScriptEditorState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let next = hub
        .as_deref()
        .map_or(!state.inlay_hints_enabled, |h| !h.config.code_inlay_hints);
    let (type_hints, parameter_hints) = hub.as_deref().map_or(
        (state.inlay_type_hints, state.inlay_parameter_hints),
        |h| {
            (
                h.config.code_inlay_type_hints,
                h.config.code_inlay_parameter_hints,
            )
        },
    );
    if let Some(hub) = hub.as_deref_mut() {
        hub.config.code_inlay_hints = next;
        let save_to_disk = persistence
            .as_deref()
            .map_or(!cfg!(test), |p| p.save_to_disk);
        if save_to_disk
            && let Err(err) = hub.config.save()
        {
            hub.set_error(err);
        }
        hub.bump();
    }
    state.apply_inlay_hint_preferences(next, type_hints, parameter_hints);
    redraw.write(RequestRedraw);
    press.propagate(false);
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(super) fn sync_code_editor_status_bar(
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    theme_mgr: Option<Res<ThemeManager>>,
    mut state: ResMut<ScriptEditorState>,
    mut q_left: Query<
        (&mut Text, &mut TextColor),
        (
            With<CodeEditorStatusLeft>,
            Without<CodeEditorStatusRight>,
            Without<CodeEditorStatusHintsText>,
        ),
    >,
    mut q_hints_pill: Query<
        (&mut BackgroundColor, &mut BorderColor),
        With<CodeEditorStatusHintsToggle>,
    >,
    mut q_hints_text: Query<
        (&mut Text, &mut TextColor),
        (
            With<CodeEditorStatusHintsText>,
            Without<CodeEditorStatusLeft>,
            Without<CodeEditorStatusRight>,
        ),
    >,
    mut q_right: Query<
        &mut Text,
        (
            With<CodeEditorStatusRight>,
            Without<CodeEditorStatusLeft>,
            Without<CodeEditorStatusHintsText>,
        ),
    >,
) {
    if *workspace_tab != WorkbenchWorkspaceTab::Script {
        return;
    }

    let theme_rev = theme_mgr.as_deref().map_or(0, |t| t.revision);
    let hints_on = state.inlay_hints_enabled;
    let next_key = match state.active_entry() {
        Some((path, entry)) => StatusBarKey {
            active_file: Some(path.to_string()),
            buffer_rev: entry.buffer.revision(),
            cursor: entry.buffer.cursor,
            anchor: entry.buffer.anchor,
            diag_rev: entry.diag_revision,
            read_only: entry.read_only,
            inlay_hints_enabled: hints_on,
            theme_rev,
        },
        None => StatusBarKey {
            inlay_hints_enabled: hints_on,
            theme_rev,
            ..StatusBarKey::default()
        },
    };
    if state.last_status_key == next_key {
        return;
    }
    state.last_status_key = next_key;

    let palette = active_palette(theme_mgr.as_deref());
    if let Ok((mut pill_bg, mut pill_border)) = q_hints_pill.single_mut() {
        if hints_on {
            pill_bg.0 = palette.tab_active_bg;
            *pill_border = BorderColor::all(palette.tab_active_border);
        } else {
            pill_bg.0 = palette.tab_inactive_bg;
            *pill_border = BorderColor::all(palette.panel_border);
        }
    }
    if let Ok((mut h_text, mut h_col)) = q_hints_text.single_mut() {
        let desired_label = if hints_on { "Hints: On" } else { "Hints: Off" };
        let desired_fg = if hints_on {
            palette.inlay_type_fg
        } else {
            palette.text_muted
        };
        if h_text.0 != desired_label {
            h_text.0 = desired_label.to_string();
        }
        if h_col.0 != desired_fg {
            h_col.0 = desired_fg;
        }
    }

    let Some((path, entry)) = state.active_entry() else {
        if let Ok((mut t, mut c)) = q_left.single_mut() {
            let msg = "Select a file from the left explorer";
            if t.0 != msg {
                t.0 = msg.to_string();
                c.0 = palette.text_muted;
            }
        }
        return;
    };

    let (line, col) = entry.buffer.offset_to_line_col(entry.buffer.cursor);
    let line_diag: Option<&Diagnostic> = entry.diagnostics.iter().find(|d| {
        let (dl, _) = entry.buffer.offset_to_line_col(d.span.start);
        dl == line
    });

    if let Ok((mut left_text, mut left_col)) = q_left.single_mut() {
        let (desired, desired_col) = if let Some(diag) = line_diag {
            let prefix = match diag.severity {
                Severity::Error => "Error",
                Severity::Warning => "Warn",
            };
            let col = match diag.severity {
                Severity::Error => colors::ERROR_RED,
                Severity::Warning => colors::PAUSE_AMBER,
            };
            (format!("{prefix}: {}", diag.message), col)
        } else {
            let lang = match entry.kind {
                DocumentKind::Hks => "HKS",
                DocumentKind::Hson => "HSON",
            };
            if entry.read_only {
                (format!("{path}   [{lang} · Read-Only]"), colors::TEXT_MUTED)
            } else {
                (format!("{path}   [{lang}]"), colors::TEXT_MUTED)
            }
        };
        if left_text.0 != desired {
            left_text.0 = desired;
        }
        if left_col.0 != desired_col {
            left_col.0 = desired_col;
        }
    }

    if let Ok(mut right_text) = q_right.single_mut() {
        let sel_info = entry
            .buffer
            .selected_text()
            .map(|s| {
                if s.len() <= 8_192 {
                    format!(" ({} selected)", s.chars().count())
                } else {
                    format!(" ({} bytes selected)", s.len())
                }
            })
            .unwrap_or_default();
        let ro_badge = if entry.read_only { "   Read-Only" } else { "" };
        let desired = format!(
            "Ln {}, Col {}{}{}   Spaces: 4   UTF-8",
            line + 1,
            col + 1,
            sel_info,
            ro_badge
        );
        if right_text.0 != desired {
            right_text.0 = desired;
        }
    }
}
