use super::components::{
    CodeEditorHScrollbarTrack, CodeEditorLineText, CodeEditorMinimapSurface,
    CodeEditorScrollbarTrack, CodeEditorSurface, CodeEditorTextViewport,
};
use super::explorer::jump_to_navigation_location;
use super::state::{
    CodeContextMenuState, CodeViewportPool, MouseSelectMode, OpenCodeBuffer,
    ScriptContextMenuState, ScriptEditorState,
};
use super::text_layout::{hit_test_inlay_hint_at_pointer, pointer_to_code_offset};
use super::{
    CODE_LINE_HEIGHT, CODE_PAD_X, CODE_SCROLL_X_RIGHT_MARGIN, CODE_SCROLLBAR_CLEARANCE,
    MINIMAP_LINE_STEP, MINIMAP_PAD_Y,
};
use crate::layout::WorkbenchWorkspaceTab;
use crate::model::EditorProject;
use crate::model::code_buffer::CodeBuffer;
use crate::ui::widgets::Overlay;
use bevy::input::mouse::{MouseScrollUnit, MouseWheel};
use bevy::input_focus::{FocusCause, InputFocus};
use bevy::picking::hover::HoverMap;
use bevy::prelude::{
    ButtonInput, ChildOf, ComputedNode, Entity, KeyCode, MessageReader, MessageWriter, MouseButton,
    On, Or, PointerButton, PointerOut, PointerOver, PointerPress, Query, Real, Res, ResMut, Time,
    UiGlobalTransform, Window, With,
};
use bevy::text::{ComputedTextBlock, TextLayoutInfo};
use bevy::window::{PrimaryWindow, RequestRedraw};
use hiraku_lsp::DocumentKind;

// ---------------------------------------------------------------------------
// Mouse Press, Drag Selection, Double/Triple Click, Scroll & Splitter
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub(super) fn on_code_surface_press(
    mut press: On<PointerPress>,
    time: Res<Time<Real>>,
    keys: Res<ButtonInput<KeyCode>>,
    q_surface: Query<Entity, With<CodeEditorSurface>>,
    q_vp: Query<(&ComputedNode, &UiGlobalTransform), With<CodeEditorTextViewport>>,
    q_line_layouts: Query<(&ComputedTextBlock, &TextLayoutInfo), With<CodeEditorLineText>>,
    mut project: ResMut<EditorProject>,
    mut focus: ResMut<InputFocus>,
    mut state: ResMut<ScriptEditorState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Ok(surface_ent) = q_surface.single() else {
        return;
    };
    let Ok((vp_computed, vp_tf)) = q_vp.single() else {
        return;
    };
    let pos = press.pointer.position;

    if press.button == PointerButton::Secondary {
        focus.set(surface_ent, FocusCause::Pressed);
        let cell_w = state.cell_width;
        if let Some(active_path) = state.active_file.clone() {
            let mut clicked_offset = None;
            {
                let state_ref = &mut *state;
                let pool = &state_ref.viewport_pool;
                if let Some(entry) = state_ref.buffers.get_mut(&active_path) {
                    let offset = pointer_to_code_offset(
                        pos,
                        vp_computed,
                        vp_tf,
                        entry,
                        pool,
                        &q_line_layouts,
                        cell_w,
                    );
                    let keep_selection = entry
                        .buffer
                        .selection_range()
                        .is_some_and(|sel| offset >= sel.start && offset <= sel.end);
                    if !keep_selection {
                        entry.buffer.set_cursor(offset, false);
                    }
                    clicked_offset = Some(offset);
                }
            }
            if let Some(offset) = clicked_offset {
                state.ensure_active_lsp_synced();
                let (is_hks, read_only) = state
                    .buffers
                    .get(&active_path)
                    .map(|b| (b.kind == DocumentKind::Hks, b.read_only))
                    .unwrap_or((false, false));
                let definition = if is_hks {
                    state.service.goto_definition(&active_path, offset)
                } else {
                    None
                };
                let references = if is_hks {
                    state.service.find_references(&active_path, offset)
                } else {
                    Vec::new()
                };
                let symbol_name = if is_hks {
                    state
                        .service
                        .symbol_name_at(&active_path, offset)
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                state.context_menu = Some(ScriptContextMenuState::CodeEditor(
                    CodeContextMenuState {
                        pos_logical: pos,
                        active_file: active_path,
                        symbol_name,
                        definition,
                        references,
                        read_only,
                    },
                ));
                state.context_menu_dirty = true;
                state.completion.close();
                state.hover.clear();
                state.reset_caret_blink();
                state.overlay_dirty = true;
                state.completion_dirty = true;
                redraw.write(RequestRedraw);
            }
        }
        press.propagate(false);
        return;
    }

    if state.context_menu.is_some() {
        state.context_menu = None;
        state.context_menu_dirty = true;
    }
    if press.button != PointerButton::Primary {
        return;
    }
    focus.set(surface_ent, FocusCause::Pressed);
    state.preferred_wrap_x = None;

    let now = time.elapsed_secs_f64();
    let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    let alt = keys.any_pressed([KeyCode::AltLeft, KeyCode::AltRight]);
    let cmd_click = if cfg!(target_os = "macos") {
        keys.any_pressed([KeyCode::SuperLeft, KeyCode::SuperRight])
    } else {
        keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight])
    };

    // Proper multi-click detection: require both time <= 380ms AND distance <= 6px!
    if now - state.last_click_secs <= 0.38 && pos.distance(state.last_click_pos) <= 6.0 {
        state.click_streak = (state.click_streak + 1).min(3);
    } else {
        state.click_streak = 1;
    }
    state.last_click_secs = now;
    state.last_click_pos = pos;
    let streak = state.click_streak;
    let cell_w = state.cell_width;

    // Double-Click (or Alt+Click) directly on a rendered inlay hint materializes `insert_text`
    // as 1 atomic Undo edit (strictly blocked on read-only `builtin://` buffers).
    if !shift
        && !cmd_click
        && (streak == 2 || (alt && streak == 1))
        && let Some(active_path) = state.active_file.clone()
    {
        let hit_hint = {
            let state_ref = &*state;
            state_ref.buffers.get(&active_path).and_then(|entry| {
                hit_test_inlay_hint_at_pointer(
                    pos,
                    vp_computed,
                    vp_tf,
                    entry,
                    &state_ref.viewport_pool,
                    &q_line_layouts,
                    cell_w,
                )
            })
        };
        if let Some(hit) = hit_hint {
            if !state.materialize_inlay_hint(&mut project, hit.hint_index)
                && let Some(entry) = state.buffers.get_mut(&active_path)
            {
                entry.buffer.set_cursor(hit.hint.offset, false);
            }
            state.mouse_selecting = false;
            state.mouse_select_mode = MouseSelectMode::Char;
            state.click_streak = 0;
            state.completion.close();
            state.hover.clear();
            state.reset_caret_blink();
            state.overlay_dirty = true;
            state.completion_dirty = true;
            redraw.write(RequestRedraw);
            press.propagate(false);
            return;
        }
    }

    // Cmd/Ctrl + Click performs quick Go to Definition on HKS symbols/modules.
    if cmd_click && !shift && streak == 1
        && let Some(active_path) = state.active_file.clone()
        && state
            .buffers
            .get(&active_path)
            .is_some_and(|b| b.kind == DocumentKind::Hks)
    {
        let offset = {
            let state_ref = &*state;
            let entry = &state_ref.buffers[&active_path];
            pointer_to_code_offset(
                pos,
                vp_computed,
                vp_tf,
                entry,
                &state_ref.viewport_pool,
                &q_line_layouts,
                cell_w,
            )
        };
        state.ensure_active_lsp_synced();
        if let Some(loc) = state.service.goto_definition(&active_path, offset) {
            jump_to_navigation_location(&mut state, &mut project, &loc);
            redraw.write(RequestRedraw);
            press.propagate(false);
            return;
        }
    }

    let mut select_mode = MouseSelectMode::Char;
    if let Some(active_path) = state.active_file.clone() {
        let state_ref = &mut *state;
        let pool = &state_ref.viewport_pool;
        if let Some(entry) = state_ref.buffers.get_mut(&active_path) {
            let offset =
                pointer_to_code_offset(pos, vp_computed, vp_tf, entry, pool, &q_line_layouts, cell_w);
            match streak {
                1 => {
                    entry.buffer.set_cursor(offset, shift);
                    select_mode = MouseSelectMode::Char;
                }
                2 => {
                    let word = entry.buffer.word_range_at(offset);
                    entry.buffer.set_selection_range(word.start, word.end);
                    select_mode = MouseSelectMode::Word(word);
                }
                _ => {
                    let line = entry.buffer.line_range_with_newline_at(offset);
                    entry.buffer.set_selection_range(line.start, line.end);
                    select_mode = MouseSelectMode::Line(line);
                }
            }
        }
    }

    state.mouse_selecting = true;
    state.mouse_select_mode = select_mode;
    state.mouse_drag_pos = pos;
    state.completion.close();
    state.hover.clear();
    state.reset_caret_blink();
    state.overlay_dirty = true;
    state.completion_dirty = true;
    redraw.write(RequestRedraw);
    press.propagate(false);
}

pub(super) fn compute_max_line_px(
    entry: &mut OpenCodeBuffer,
    cell_w: f32,
    pool: &CodeViewportPool,
    q_line_layouts: &Query<(&ComputedTextBlock, &TextLayoutInfo), With<CodeEditorLineText>>,
) -> f32 {
    let mut max_px = entry.max_visual_cols() * cell_w;
    for row in &pool.rows {
        if let Ok((_, info)) = q_line_layouts.get(row.line_root)
            && info.scale_factor > 0.001
        {
            let shaped_w = info.size.x / info.scale_factor;
            if shaped_w > max_px {
                max_px = shaped_w;
            }
        }
    }
    max_px
}

/// Computes `(total_scrollable_width_px, max_scroll_x_px)` for the active code viewport.
///
/// When every line fits inside `vp_w` (clearing both `CODE_PAD_X` margins and the vertical
/// scrollbar), `max_scroll_x` is strictly `0.0` so short files never drift horizontally.
pub(super) fn compute_horizontal_scroll_metrics(max_line_px: f32, vp_w: f32) -> (f32, f32) {
    let vp_w = vp_w.max(1.0);
    let natural_w = max_line_px + CODE_PAD_X * 2.0 + CODE_SCROLLBAR_CLEARANCE;
    if natural_w <= vp_w {
        (vp_w, 0.0)
    } else {
        let total_w = (max_line_px + CODE_PAD_X + CODE_SCROLL_X_RIGHT_MARGIN).max(natural_w);
        let max_scroll_x = (total_w - vp_w).max(0.0);
        (total_w, max_scroll_x)
    }
}

pub(super) fn scrollbar_thumb_metrics(total: f32, viewport: f32, track_len: f32) -> Option<(f32, f32)> {
    let max_scroll = total - viewport;
    if max_scroll <= 0.5 {
        return None;
    }
    let ratio = (viewport / total.max(1.0)).clamp(0.06, 1.0);
    let thumb_len = (track_len * ratio).max(24.0).min(track_len);
    Some((thumb_len, max_scroll))
}

pub(super) fn compute_scrollbar_grab_offset(
    pointer_coord: f32,
    track_c: &ComputedNode,
    track_tf: &UiGlobalTransform,
    is_horizontal: bool,
    current_scroll: f32,
    total: f32,
    viewport: f32,
) -> f32 {
    let inv = track_c.inverse_scale_factor();
    let (_, _, center) = track_tf.to_scale_angle_translation();
    let (track_len, track_start) = if is_horizontal {
        (
            (track_c.size().x * inv).max(1.0),
            (center.x - track_c.size().x * 0.5) * inv,
        )
    } else {
        (
            (track_c.size().y * inv).max(1.0),
            (center.y - track_c.size().y * 0.5) * inv,
        )
    };
    let Some((thumb_len, max_scroll)) = scrollbar_thumb_metrics(total, viewport, track_len) else {
        return 0.0;
    };
    let pointer_rel = pointer_coord - track_start;
    let scroll_frac = (current_scroll / max_scroll).clamp(0.0, 1.0);
    let thumb_pos = scroll_frac * (track_len - thumb_len).max(0.0);
    if pointer_rel >= thumb_pos - 2.0 && pointer_rel <= thumb_pos + thumb_len + 2.0 {
        pointer_rel - thumb_pos
    } else {
        thumb_len * 0.5
    }
}

pub(super) fn on_code_vscroll_press(
    mut press: On<PointerPress>,
    q_track: Query<(&ComputedNode, &UiGlobalTransform), With<CodeEditorScrollbarTrack>>,
    q_vp: Query<&ComputedNode, With<CodeEditorTextViewport>>,
    mut state: ResMut<ScriptEditorState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    state.dragging_vscroll = true;
    if let Ok((track_c, track_tf)) = q_track.single() {
        let vp_h = q_vp
            .single()
            .map(|c| c.size().y * c.inverse_scale_factor())
            .unwrap_or(500.0);
        if let Some((_, entry)) = state.active_entry() {
            let total_h = entry.total_content_height();
            state.vscroll_grab_offset = compute_scrollbar_grab_offset(
                press.pointer.position.y,
                track_c,
                track_tf,
                false,
                entry.scroll_y,
                total_h,
                vp_h,
            );
        }
        apply_vscroll_pointer(press.pointer.position.y, track_c, track_tf, vp_h, &mut state);
        redraw.write(RequestRedraw);
    }
    press.propagate(false);
}

pub(super) fn apply_vscroll_pointer(
    pointer_y: f32,
    track_c: &ComputedNode,
    track_tf: &UiGlobalTransform,
    vp_h: f32,
    state: &mut ScriptEditorState,
) {
    let inv = track_c.inverse_scale_factor();
    let (_, _, center) = track_tf.to_scale_angle_translation();
    let track_h = (track_c.size().y * inv).max(1.0);
    let track_top = (center.y - track_c.size().y * 0.5) * inv;
    let pointer_rel = pointer_y - track_top;
    let grab_offset = state.vscroll_grab_offset;
    let mut changed = false;
    if let Some((_, entry)) = state.active_entry_mut() {
        let total_h = entry.total_content_height();
        if let Some((thumb_h, max_scroll)) = scrollbar_thumb_metrics(total_h, vp_h, track_h) {
            let travel = (track_h - thumb_h).max(1.0);
            let frac = ((pointer_rel - grab_offset) / travel).clamp(0.0, 1.0);
            let next = frac * max_scroll;
            if (next - entry.scroll_y).abs() > 0.25 {
                entry.scroll_y = next;
                changed = true;
            }
        }
    }
    if changed {
        state.hover.clear();
        state.content_dirty = true;
        state.overlay_dirty = true;
        state.completion_dirty = true;
    }
}

pub(super) fn on_code_hscroll_press(
    mut press: On<PointerPress>,
    q_track: Query<(&ComputedNode, &UiGlobalTransform), With<CodeEditorHScrollbarTrack>>,
    q_vp: Query<&ComputedNode, With<CodeEditorTextViewport>>,
    q_line_layouts: Query<(&ComputedTextBlock, &TextLayoutInfo), With<CodeEditorLineText>>,
    mut state: ResMut<ScriptEditorState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    state.dragging_hscroll = true;
    if let Ok((track_c, track_tf)) = q_track.single() {
        let vp_w = q_vp
            .single()
            .map(|c| c.size().x * c.inverse_scale_factor())
            .unwrap_or(600.0);
        let cell_w = state.cell_width;
        if let Some(active_path) = state.active_file.clone() {
            let state_ref = &mut *state;
            let pool = &state_ref.viewport_pool;
            if let Some(entry) = state_ref.buffers.get_mut(&active_path) {
                let max_line_px = compute_max_line_px(entry, cell_w, pool, &q_line_layouts);
                let (total_w, _) = compute_horizontal_scroll_metrics(max_line_px, vp_w);
                let cur_x = entry.scroll_x;
                state.hscroll_grab_offset = compute_scrollbar_grab_offset(
                    press.pointer.position.x,
                    track_c,
                    track_tf,
                    true,
                    cur_x,
                    total_w,
                    vp_w,
                );
            }
        }
        apply_hscroll_pointer(
            press.pointer.position.x,
            track_c,
            track_tf,
            vp_w,
            &q_line_layouts,
            &mut state,
        );
        redraw.write(RequestRedraw);
    }
    press.propagate(false);
}

pub(super) fn apply_hscroll_pointer(
    pointer_x: f32,
    track_c: &ComputedNode,
    track_tf: &UiGlobalTransform,
    vp_w: f32,
    q_line_layouts: &Query<(&ComputedTextBlock, &TextLayoutInfo), With<CodeEditorLineText>>,
    state: &mut ScriptEditorState,
) {
    let inv = track_c.inverse_scale_factor();
    let (_, _, center) = track_tf.to_scale_angle_translation();
    let track_w = (track_c.size().x * inv).max(1.0);
    let track_left = (center.x - track_c.size().x * 0.5) * inv;
    let pointer_rel = pointer_x - track_left;
    let grab_offset = state.hscroll_grab_offset;
    let cell_w = state.cell_width;
    let mut changed = false;
    if let Some(active_path) = state.active_file.clone() {
        let state_ref = &mut *state;
        let pool = &state_ref.viewport_pool;
        if let Some(entry) = state_ref.buffers.get_mut(&active_path) {
            let max_line_px = compute_max_line_px(entry, cell_w, pool, q_line_layouts);
            let (total_w, _) = compute_horizontal_scroll_metrics(max_line_px, vp_w);
            if let Some((thumb_w, max_scroll)) = scrollbar_thumb_metrics(total_w, vp_w, track_w) {
                let travel = (track_w - thumb_w).max(1.0);
                let frac = ((pointer_rel - grab_offset) / travel).clamp(0.0, 1.0);
                let next = frac * max_scroll;
                if (next - entry.scroll_x).abs() > 0.25 {
                    entry.scroll_x = next;
                    changed = true;
                }
            }
        }
    }
    if changed {
        state.hover.clear();
        state.content_dirty = true;
        state.overlay_dirty = true;
        state.completion_dirty = true;
    }
}

/// Computes `(lens_top, lens_h, max_lens_travel, minimap_scroll_y, max_scroll_y)` in logical px.
///
/// - Short files (`total_code_h <= vp_h`): lens sits at `top = 0` with height `(vp_h * scale)`
///   matching a proportional viewport frame.
/// - Medium files (`doc_minimap_h <= vp_h`): `minimap_scroll_y = 0`, lens slides from `0` down to
///   `doc_minimap_h - lens_h` at exact `MINIMAP_LINE_STEP / CODE_LINE_HEIGHT` scale.
/// - Long files (`doc_minimap_h > vp_h`): lens slides across `0..(vp_h - lens_h)` while the
///   minimap canvas scrolls proportionally underneath so the framed miniature code always aligns
///   with the visible lines in the main editor.
pub(super) fn compute_minimap_lens_geometry(
    minimap_line_count: usize,
    total_code_h: f32,
    scroll_y: f32,
    vp_h: f32,
) -> (f32, f32, f32, f32, f32) {
    let vp_h = vp_h.max(24.0);
    let lines = minimap_line_count.max(1) as f32;
    let max_scroll_y = (total_code_h - vp_h).max(0.0);
    let scale = MINIMAP_LINE_STEP / CODE_LINE_HEIGHT;
    let doc_minimap_h = MINIMAP_PAD_Y * 2.0 + lines * MINIMAP_LINE_STEP;
    let lens_h = (vp_h * scale).max(18.0).min(vp_h);

    if max_scroll_y <= 0.5 {
        return (0.0, lens_h, 0.0, 0.0, 0.0);
    }
    let scroll_frac = (scroll_y / max_scroll_y).clamp(0.0, 1.0);
    let max_lens_travel = (doc_minimap_h - lens_h)
        .max(0.0)
        .min((vp_h - lens_h).max(0.0));
    let lens_top = scroll_frac * max_lens_travel;
    let max_mm_scroll = (doc_minimap_h - vp_h).max(0.0);
    let minimap_scroll_y = scroll_frac * max_mm_scroll;
    (lens_top, lens_h, max_lens_travel, minimap_scroll_y, max_scroll_y)
}

pub(super) fn on_code_right_rail_consume_press(mut press: On<PointerPress>) {
    press.propagate(false);
}

pub(super) fn on_code_minimap_frame_over(
    _: On<PointerOver>,
    mut state: ResMut<ScriptEditorState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if !state.minimap_frame_hovered {
        state.minimap_frame_hovered = true;
        redraw.write(RequestRedraw);
    }
}

pub(super) fn on_code_minimap_frame_out(
    _: On<PointerOut>,
    mut state: ResMut<ScriptEditorState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if state.minimap_frame_hovered {
        state.minimap_frame_hovered = false;
        redraw.write(RequestRedraw);
    }
}

pub(super) fn on_code_minimap_frame_press(
    mut press: On<PointerPress>,
    q_mm: Query<(&ComputedNode, &UiGlobalTransform), With<CodeEditorMinimapSurface>>,
    q_vp: Query<&ComputedNode, With<CodeEditorTextViewport>>,
    mut state: ResMut<ScriptEditorState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    press.propagate(false);
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok((mm_c, mm_tf)) = q_mm.single() else {
        return;
    };
    let vp_h = q_vp
        .single()
        .map(|c| c.size().y * c.inverse_scale_factor())
        .unwrap_or(600.0);
    let inv = mm_c.inverse_scale_factor();
    let (_, _, center) = mm_tf.to_scale_angle_translation();
    let mm_top = (center.y - mm_c.size().y * 0.5) * inv;
    let pointer_local_y = press.pointer.position.y - mm_top;

    if let Some((_, entry)) = state.active_entry() {
        let (lens_top, _, _, _, _) = compute_minimap_lens_geometry(
            entry.buffer.line_count(),
            entry.total_content_height(),
            entry.scroll_y,
            vp_h,
        );
        state.minimap_grab_offset = pointer_local_y - lens_top;
    }
    state.dragging_minimap = true;
    redraw.write(RequestRedraw);
}

pub(super) fn on_code_minimap_surface_press(
    mut press: On<PointerPress>,
    q_mm: Query<(&ComputedNode, &UiGlobalTransform), With<CodeEditorMinimapSurface>>,
    q_vp: Query<&ComputedNode, With<CodeEditorTextViewport>>,
    mut state: ResMut<ScriptEditorState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    press.propagate(false);
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok((mm_c, mm_tf)) = q_mm.single() else {
        return;
    };
    let vp_h = q_vp
        .single()
        .map(|c| c.size().y * c.inverse_scale_factor())
        .unwrap_or(600.0);
    if let Some((_, entry)) = state.active_entry() {
        let (_, lens_h, _, _, _) = compute_minimap_lens_geometry(
            entry.buffer.line_count(),
            entry.total_content_height(),
            entry.scroll_y,
            vp_h,
        );
        state.minimap_grab_offset = lens_h * 0.5;
    }
    state.dragging_minimap = true;
    apply_minimap_pointer(press.pointer.position.y, mm_c, mm_tf, vp_h, &mut state);
    redraw.write(RequestRedraw);
}

pub(super) fn apply_minimap_pointer(
    pointer_y: f32,
    mm_c: &ComputedNode,
    mm_tf: &UiGlobalTransform,
    vp_h: f32,
    state: &mut ScriptEditorState,
) {
    let inv = mm_c.inverse_scale_factor();
    let (_, _, center) = mm_tf.to_scale_angle_translation();
    let mm_top = (center.y - mm_c.size().y * 0.5) * inv;
    let pointer_local_y = pointer_y - mm_top;
    let grab_offset = state.minimap_grab_offset;
    let mut changed = false;
    if let Some((_, entry)) = state.active_entry_mut() {
        let (_, _, max_lens_travel, _, max_scroll_y) = compute_minimap_lens_geometry(
            entry.buffer.line_count(),
            entry.total_content_height(),
            entry.scroll_y,
            vp_h,
        );
        if max_scroll_y > 0.5 && max_lens_travel > 0.5 {
            let frac = ((pointer_local_y - grab_offset) / max_lens_travel).clamp(0.0, 1.0);
            let next = frac * max_scroll_y;
            if (next - entry.scroll_y).abs() > 0.25 {
                entry.scroll_y = next;
                changed = true;
            }
        }
    }
    if changed {
        state.hover.clear();
        state.content_dirty = true;
        state.overlay_dirty = true;
        state.completion_dirty = true;
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(super) fn handle_code_editor_mouse_drag_and_scroll(
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    time: Res<Time<Real>>,
    buttons: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    mut wheel: MessageReader<MouseWheel>,
    windows: Query<&Window, With<PrimaryWindow>>,
    hover_map: Res<HoverMap>,
    parents: Query<&ChildOf>,
    overlays: Query<(), With<Overlay>>,
    q_surface: Query<Entity, With<CodeEditorSurface>>,
    q_tracks: Query<
        (
            &ComputedNode,
            &UiGlobalTransform,
            Option<&CodeEditorScrollbarTrack>,
            Option<&CodeEditorHScrollbarTrack>,
            Option<&CodeEditorMinimapSurface>,
        ),
        Or<(
            With<CodeEditorScrollbarTrack>,
            With<CodeEditorHScrollbarTrack>,
            With<CodeEditorMinimapSurface>,
        )>,
    >,
    q_vp: Query<(&ComputedNode, &UiGlobalTransform), With<CodeEditorTextViewport>>,
    q_line_layouts: Query<(&ComputedTextBlock, &TextLayoutInfo), With<CodeEditorLineText>>,
    mut state: ResMut<ScriptEditorState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if *workspace_tab != WorkbenchWorkspaceTab::Script {
        state.mouse_selecting = false;
        state.mouse_select_mode = MouseSelectMode::Char;
        state.dragging_vscroll = false;
        state.dragging_hscroll = false;
        state.dragging_minimap = false;
        return;
    }

    if state.dragging_minimap {
        if !buttons.pressed(MouseButton::Left) {
            state.dragging_minimap = false;
            redraw.write(RequestRedraw);
        } else if let Ok(win) = windows.single()
            && let Some(pos) = win.cursor_position()
            && let Some((mm_c, mm_tf, _, _, _)) =
                q_tracks.iter().find(|(_, _, _, _, mm)| mm.is_some())
        {
            let vp_h = q_vp
                .single()
                .map(|(c, _)| c.size().y * c.inverse_scale_factor())
                .unwrap_or(600.0);
            apply_minimap_pointer(pos.y, mm_c, mm_tf, vp_h, &mut state);
            redraw.write(RequestRedraw);
        }
        return;
    }

    if state.dragging_vscroll {
        if !buttons.pressed(MouseButton::Left) {
            state.dragging_vscroll = false;
        } else if let Ok(win) = windows.single()
            && let Some(pos) = win.cursor_position()
            && let Some((track_c, track_tf, _, _, _)) =
                q_tracks.iter().find(|(_, _, v, _, _)| v.is_some())
        {
            let vp_h = q_vp
                .single()
                .map(|(c, _)| c.size().y * c.inverse_scale_factor())
                .unwrap_or(500.0);
            apply_vscroll_pointer(pos.y, track_c, track_tf, vp_h, &mut state);
            redraw.write(RequestRedraw);
        }
        return;
    }

    if state.dragging_hscroll {
        if !buttons.pressed(MouseButton::Left) {
            state.dragging_hscroll = false;
        } else if let Ok(win) = windows.single()
            && let Some(pos) = win.cursor_position()
            && let Some((track_c, track_tf, _, _, _)) =
                q_tracks.iter().find(|(_, _, _, h, _)| h.is_some())
        {
            let vp_w = q_vp
                .single()
                .map(|(c, _)| c.size().x * c.inverse_scale_factor())
                .unwrap_or(600.0);
            apply_hscroll_pointer(pos.x, track_c, track_tf, vp_w, &q_line_layouts, &mut state);
            redraw.write(RequestRedraw);
        }
        return;
    }

    if state.mouse_selecting {
        if !buttons.pressed(MouseButton::Left) {
            state.mouse_selecting = false;
            state.mouse_select_mode = MouseSelectMode::Char;
        } else if let Ok(win) = windows.single()
            && let Some(cursor_pos) = win.cursor_position()
            && let Ok((vp_computed, vp_tf)) = q_vp.single()
        {
            let inv = vp_computed.inverse_scale_factor();
            let (_, _, center_phys) = vp_tf.to_scale_angle_translation();
            let half_phys = vp_computed.size() * 0.5;
            let vp_top = (center_phys.y - half_phys.y) * inv;
            let vp_bottom = (center_phys.y + half_phys.y) * inv;
            let vp_left = (center_phys.x - half_phys.x) * inv;
            let vp_right = (center_phys.x + half_phys.x) * inv;
            let vp_h = (vp_bottom - vp_top).max(1.0);
            let cell_w = state.cell_width;
            let prev_drag_pos = state.mouse_drag_pos;
            let select_mode = state.mouse_select_mode.clone();
            let pointer_moved = cursor_pos.distance(prev_drag_pos) > 0.5;
            let mut scrolled = false;
            let mut selection_changed = false;

            if let Some(active_path) = state.active_file.clone() {
                let state_ref = &mut *state;
                let pool = &state_ref.viewport_pool;
                if let Some(entry) = state_ref.buffers.get_mut(&active_path) {
                    // Smooth edge auto-scroll when dragging outside the text viewport.
                    let vp_w = (vp_right - vp_left).max(1.0);
                    let max_scroll_x = if state_ref.word_wrap {
                        0.0
                    } else {
                        let max_line_px = compute_max_line_px(entry, cell_w, pool, &q_line_layouts);
                        compute_horizontal_scroll_metrics(max_line_px, vp_w).1
                    };
                    let max_scroll_y = (entry.total_content_height() - vp_h).max(0.0);
                    if cursor_pos.y < vp_top {
                        let speed = ((vp_top - cursor_pos.y) * 0.25).clamp(4.0, 28.0);
                        entry.scroll_y = (entry.scroll_y - speed).clamp(0.0, max_scroll_y);
                        scrolled = true;
                    } else if cursor_pos.y > vp_bottom {
                        let speed = ((cursor_pos.y - vp_bottom) * 0.25).clamp(4.0, 28.0);
                        entry.scroll_y = (entry.scroll_y + speed).clamp(0.0, max_scroll_y);
                        scrolled = true;
                    }
                    if cursor_pos.x < vp_left {
                        let speed = ((vp_left - cursor_pos.x) * 0.25).clamp(4.0, 28.0);
                        entry.scroll_x = (entry.scroll_x - speed).clamp(0.0, max_scroll_x);
                        scrolled = true;
                    } else if cursor_pos.x > vp_right {
                        let speed = ((cursor_pos.x - vp_right) * 0.25).clamp(4.0, 28.0);
                        entry.scroll_x = (entry.scroll_x + speed).clamp(0.0, max_scroll_x);
                        scrolled = true;
                    }

                    // Only mutate selection on actual drag movement or edge auto-scroll;
                    // holding still after a double/triple click must preserve the full word/line!
                    if pointer_moved || scrolled {
                        let offset = pointer_to_code_offset(
                            cursor_pos,
                            vp_computed,
                            vp_tf,
                            entry,
                            pool,
                            &q_line_layouts,
                            cell_w,
                        );
                        selection_changed = apply_drag_selection(&mut entry.buffer, &select_mode, offset);
                    }
                }
            }
            if scrolled {
        state.hover.clear();
                state.content_dirty = true;
                redraw.write(RequestRedraw);
            }
            if selection_changed {
                state.mouse_drag_pos = cursor_pos;
                state.reset_caret_blink();
                state.overlay_dirty = true;
                redraw.write(RequestRedraw);
            }
        }
    }

    let events: Vec<MouseWheel> = wheel.read().copied().collect();
    if events.is_empty() || state.references_popup.open {
        return;
    }
    let over_overlay = hover_map.values().any(|hits| {
        hits.keys().any(|&e| {
            overlays.contains(e) || parents.iter_ancestors(e).any(|a| overlays.contains(a))
        })
    });
    if over_overlay {
        return;
    }
    let Ok(surface_ent) = q_surface.single() else {
        return;
    };
    let hovered_code = hover_map.values().any(|hits| {
        hits.keys()
            .any(|&e| e == surface_ent || parents.iter_ancestors(e).any(|a| a == surface_ent))
    });
    if !hovered_code {
        return;
    }
    let (vp_w, vp_h) = q_vp
        .single()
        .map(|(c, _)| {
            let inv = c.inverse_scale_factor();
            (c.size().x * inv, c.size().y * inv)
        })
        .unwrap_or((600.0, 500.0));
    let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    let cell_w = state.cell_width;
    let now_secs = time.elapsed_secs_f64();

    let mut scrolled = false;
    if let Some(active_path) = state.active_file.clone() {
        let state_ref = &mut *state;
        let word_wrap = state_ref.word_wrap;
        let mut dy = 0.0f32;
        let mut dx = 0.0f32;
        for ev in events {
            match ev.unit {
                MouseScrollUnit::Line => {
                    let sx = ev.x * 32.0;
                    let sy = ev.y * CODE_LINE_HEIGHT * 3.0;
                    if shift && sx.abs() < 0.01 {
                        dx += sy;
                    } else {
                        dx += sx;
                        dy += sy;
                    }
                }
                MouseScrollUnit::Pixel => {
                    if shift && ev.x.abs() < 0.01 {
                        dx += ev.y;
                    } else if word_wrap {
                        dy += ev.y;
                    } else {
                        let (fx, fy) = state_ref
                            .scroll_lock
                            .filter_pixel_delta(now_secs, ev.x, ev.y);
                        dx += fx;
                        dy += fy;
                    }
                }
            }
        }
        let pool = &state_ref.viewport_pool;
        if let Some(entry) = state_ref.buffers.get_mut(&active_path) {
            let max_scroll_x = if word_wrap {
                0.0
            } else {
                let max_line_px = compute_max_line_px(entry, cell_w, pool, &q_line_layouts);
                compute_horizontal_scroll_metrics(max_line_px, vp_w).1
            };
            let max_scroll_y = (entry.total_content_height() - vp_h).max(0.0);
            let next_y = (entry.scroll_y - dy).clamp(0.0, max_scroll_y);
            let next_x = (entry.scroll_x - dx).clamp(0.0, max_scroll_x);
            if (next_y - entry.scroll_y).abs() > 0.01 || (next_x - entry.scroll_x).abs() > 0.01 {
                entry.scroll_y = next_y;
                entry.scroll_x = next_x;
                scrolled = true;
            }
        }
    }
    if scrolled {
        state.hover.clear();
        state.content_dirty = true;
        state.overlay_dirty = true;
        state.completion_dirty = true;
        redraw.write(RequestRedraw);
    }
}

pub(super) fn apply_drag_selection(buffer: &mut CodeBuffer, mode: &MouseSelectMode, offset: usize) -> bool {
    match mode {
        MouseSelectMode::Char => {
            if offset != buffer.cursor {
                buffer.set_cursor(offset, true);
                true
            } else {
                false
            }
        }
        MouseSelectMode::Word(base) => {
            let cur = buffer.word_range_at(offset);
            let (anchor, cursor) = if cur.start < base.start {
                (base.end, cur.start)
            } else {
                (base.start, cur.end)
            };
            if buffer.anchor != anchor || buffer.cursor != cursor {
                buffer.set_selection_range(anchor, cursor);
                true
            } else {
                false
            }
        }
        MouseSelectMode::Line(base) => {
            let cur = buffer.line_range_with_newline_at(offset);
            let (anchor, cursor) = if cur.start < base.start {
                (base.end, cur.start)
            } else {
                (base.start, cur.end)
            };
            if buffer.anchor != anchor || buffer.cursor != cursor {
                buffer.set_selection_range(anchor, cursor);
                true
            } else {
                false
            }
        }
    }
}
