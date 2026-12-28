use super::super::components::{
    CodeEditorHoverPopup, CodeEditorLineText, CodeEditorStatusHintsText,
    CodeEditorStatusHintsToggle, CodeEditorStatusLeft, CodeEditorStatusRight, CodeEditorSurface,
    CodeEditorTextViewport,
};
use super::super::hover_status::{
    on_code_status_hints_toggle_press, rebuild_code_hover_popup, sync_code_editor_status_bar,
    update_code_editor_hover,
};
use super::super::keyboard_ime::after_buffer_mutated;
use super::super::lsp::sync_lsp_and_project_files;
use super::super::overlays::collect_line_span_subrow_rects;
use super::super::pointer_input::{compute_horizontal_scroll_metrics, on_code_surface_press};
use super::super::state::{
    CodeViewportPool, OpenCodeBuffer, ScriptEditorState, WrapCacheKey, adjust_inlay_hints_for_edit,
    estimate_inlay_hint_pixel_width, estimate_line_pixel_width, estimate_text_pixel_width,
};
use super::super::text_layout::{
    ByteAffinity, LineInlayHint, collect_line_inlay_hints, expected_rendered_line_len,
    format_rendered_inlay_hint, hit_test_inlay_hint_xy, hit_test_line_xy, measure_line_byte_pos,
    raw_byte_to_rendered_byte, rendered_byte_to_raw_byte,
};
use super::super::viewport::{build_rendered_line_runs, populate_line_spans};
use super::super::{
    CODE_FONT_SIZE, CODE_INLAY_FONT_SIZE, CODE_LINE_HEIGHT, CODE_PAD_X, CODE_PAD_Y,
    LARGE_SCRIPT_FAST_PATH_BYTES,
};
use crate::layout::WorkbenchWorkspaceTab;
use crate::model::EditorProject;
use crate::model::code_buffer::{CodeBuffer, slice_highlights_for_line};
use crate::theme::{EditorPalette, ThemeManager, colors};
use crate::ui::preferences::PreferencesPersistence;
use crate::ui::start_screen::{AppViewMode, HubState};
use bevy::camera::NormalizedRenderTarget;
use bevy::input_focus::InputFocus;
use bevy::picking::backend::HitData;
use bevy::picking::events::{Pointer, PointerPress};
use bevy::picking::pointer::{Location, PointerId};
use bevy::prelude::{
    App, AssetApp, BackgroundColor, BorderColor, ButtonInput, Children, Color, ComputedNode,
    Display, Entity, Font, FontSize, IntoScheduleConfigs, KeyCode, Messages, Node, PointerButton,
    Real, TaskPoolPlugin, Text, TextColor, TextFont, TextSpan, Time, UiGlobalTransform, Update,
    Vec2, Window, With, World, default,
};
use bevy::text::{ComputedTextBlock, FontSource, LineHeight, TextLayoutInfo};
use bevy::window::{PrimaryWindow, RequestRedraw};
use hiraku_lsp::{DocumentKind, InlayHint, InlayHintConfig, InlayHintKind, highlight_range};
use std::time::Duration;

fn make_hint(
    offset: usize,
    label: &str,
    kind: InlayHintKind,
    insert_text: Option<&str>,
    tooltip: Option<&str>,
) -> InlayHint {
    InlayHint {
        offset,
        label: label.to_string(),
        kind,
        padding_left: false,
        padding_right: false,
        tooltip: tooltip.map(str::to_string),
        insert_text: insert_text.map(str::to_string),
    }
}

fn make_open_hks_buffer(src: &str, hints: Vec<InlayHint>) -> OpenCodeBuffer {
    OpenCodeBuffer {
        kind: DocumentKind::Hks,
        buffer: CodeBuffer::new(src),
        diagnostics: Vec::new(),
        highlights: highlight_range(src, 0..src.len()),
        text_templates: Vec::new(),
        inlay_hints: hints,
        inlay_hints_text: src.to_string(),
        inlay_hints_rev: 1,
        inlay_config: InlayHintConfig::default(),
        lsp_synced: true,
        project_synced: true,
        diag_revision: 1,
        dirty: false,
        read_only: false,
        scroll_x: 0.0,
        scroll_y: 0.0,
        cached_width_rev: 0,
        cached_width_inlay_key: (0, 0),
        cached_max_vcols: 0.0,
        wrap_line_rows: Vec::new(),
        wrap_line_hashes: Vec::new(),
        wrap_line_exact: Vec::new(),
        wrap_row_prefix: Vec::new(),
        wrap_cache_key: WrapCacheKey::default(),
        synced_project_revision: 0,
        disk_source: src.to_string(),
    }
}

#[test]
fn rendered_line_len_matches_spawned_text_spans_across_tabs_cjk_preedit_and_multi_hints() {
    let line = "\tlet 主角 = scene.movePicture(\"立绘A\", 120, -40)";
    let actor_end = line.find("主角").unwrap() + "主角".len();
    let arg0_off = line.find("\"立绘A\"").unwrap();
    let arg1_off = line.find("120").unwrap();
    let arg2_off = line.find("-40").unwrap();

    let hints = vec![
        make_hint(actor_end, ": Picture", InlayHintKind::Type, Some(": Picture"), None),
        make_hint(arg0_off, "id: ", InlayHintKind::Parameter, None, None),
        make_hint(arg1_off, "x: ", InlayHintKind::Parameter, None, None),
        make_hint(arg2_off, "y: ", InlayHintKind::Parameter, Some("y: "), None),
    ];
    let entry = make_open_hks_buffer(line, hints);
    let line_hints = collect_line_inlay_hints(&entry, 0);
    assert_eq!(line_hints.len(), 4);

    let tokens = highlight_range(line, 0..line.len());
    let segments = slice_highlights_for_line(0, line.len(), &tokens);
    let dark = EditorPalette::dark();
    let bright = EditorPalette::bright();

    // Test every combination of IME preedit offsets: None, line start, at Type hint anchor,
    // mid-CJK identifier, at Parameter hint anchor, and line end!
    let preedit_cases = [
        None,
        Some((0, "nihao")),
        Some((actor_end, "候选词")),
        Some((arg0_off, "pre_id")),
        Some((arg1_off, "１２")),
        Some((line.len(), "//尾注")),
    ];

    let mut world = World::new();
    let line_root = world.spawn(Text::new("")).id();

    for palette in [&dark, &bright] {
        for pre in preedit_cases {
            let expected_len = expected_rendered_line_len(line, pre, &line_hints);
            let runs = build_rendered_line_runs(
                line,
                &segments,
                pre,
                &line_hints,
                palette.inlay_type_fg,
                palette.inlay_param_fg,
            );
            let run_bytes: usize = runs.iter().map(|r| r.text.len()).sum();
            assert_eq!(
                run_bytes, expected_len,
                "build_rendered_line_runs byte sum must match expected_rendered_line_len for pre={pre:?}"
            );

            // Also verify actual ECS `populate_line_spans` spawned `TextSpan` children!
            {
                let mut commands = world.commands();
                populate_line_spans(
                    &mut commands,
                    line_root,
                    line,
                    &segments,
                    pre,
                    &line_hints,
                    palette.inlay_type_fg,
                    palette.inlay_param_fg,
                    &FontSource::default(),
                );
            }
            world.flush();

            let children = world.get::<Children>(line_root).expect("spawned spans");
            let mut ecs_bytes = 0usize;
            let mut saw_type_span = false;
            let mut saw_param_span = false;
            for &child in children {
                let span = world.get::<TextSpan>(child).unwrap();
                let font = world.get::<TextFont>(child).unwrap();
                let lh = world.get::<LineHeight>(child).unwrap();
                let col = world.get::<TextColor>(child).unwrap().0;
                assert_eq!(
                    *lh,
                    LineHeight::Px(CODE_LINE_HEIGHT),
                    "every TextSpan must keep strict 20px row height"
                );
                ecs_bytes += span.0.len();
                if span.0 == ": Picture" {
                    saw_type_span = true;
                    assert_eq!(font.font_size, FontSize::Px(CODE_INLAY_FONT_SIZE));
                    assert_eq!(col, palette.inlay_type_fg);
                } else if span.0 == "id: " || span.0 == "x: " || span.0 == "y: " {
                    saw_param_span = true;
                    assert_eq!(font.font_size, FontSize::Px(CODE_INLAY_FONT_SIZE));
                    assert_eq!(col, palette.inlay_param_fg);
                } else {
                    assert_eq!(font.font_size, FontSize::Px(CODE_FONT_SIZE));
                }
            }
            assert!(saw_type_span && saw_param_span);
            assert_eq!(
                ecs_bytes, expected_len,
                "ECS TextSpan UTF-8 byte sum must equal expected_rendered_line_len for pre={pre:?}"
            );
        }
    }

    // Synthetic identical-offset Type + Parameter hints + padding deduplication + empty-line hints:
    let padded_hint = InlayHint {
        offset: 9,
        label: ":Actor".into(),
        kind: InlayHintKind::Type,
        padding_left: true,
        padding_right: true,
        tooltip: None,
        insert_text: None,
    };
    // In `"let akari = 1"`, byte 9 is followed by `' '`, so `padding_right` must NOT double-space!
    assert_eq!(
        format_rendered_inlay_hint("let akari = 1", 9, &padded_hint).as_ref(),
        " :Actor"
    );
    assert_eq!(
        format_rendered_inlay_hint("let akari=1", 9, &padded_hint).as_ref(),
        " :Actor "
    );

    let same_off_hints = [
        LineInlayHint {
            hint_index: 0,
            rel_off: 4,
            kind: InlayHintKind::Parameter,
            rendered: "p: ".into(),
        },
        LineInlayHint {
            hint_index: 1,
            rel_off: 4,
            kind: InlayHintKind::Type,
            rendered: ": Int".into(),
        },
    ];
    let same_runs = build_rendered_line_runs(
        "abcd1234",
        &[],
        Some((4, "PRE")),
        &same_off_hints,
        colors::SYN_INLAY_TYPE,
        colors::SYN_INLAY_PARAM,
    );
    let concat: String = same_runs.iter().map(|r| r.text.as_str()).collect();
    // `Type` precedes `Parameter` at identical offset, and `PRE` precedes `: Int`:
    assert_eq!(concat, "abcdPRE: Intp: 1234");
    assert_eq!(
        concat.len(),
        expected_rendered_line_len("abcd1234", Some((4, "PRE")), &same_off_hints)
    );
}

#[test]
fn cursor_affinity_token_highlight_bounds_and_multi_hint_click_hit_testing_are_exact() {
    // 1. Type hint affinity: `let akari = char("akari")` -> `: Actor` anchored at `akari`'s end (byte 9).
    let type_line = "let akari = char(\"akari\")";
    let akari_start = 4usize;
    let akari_end = 9usize;
    let entry_type = make_open_hks_buffer(
        type_line,
        vec![make_hint(
            akari_end,
            ": Actor",
            InlayHintKind::Type,
            Some(": Actor"),
            Some("Inferred type `Actor`"),
        )],
    );
    let type_hints = collect_line_inlay_hints(&entry_type, 0);

    // Caret at `akari_end` (9) MUST sit BEFORE `: Actor` (rendered byte 9, NOT 16!).
    assert_eq!(
        raw_byte_to_rendered_byte(type_line, akari_end, None, &type_hints, ByteAffinity::Caret),
        9
    );
    // Caret one space to the right (raw byte 10) sits AFTER `: Actor ` (rendered byte 10 + 7 = 17).
    assert_eq!(
        raw_byte_to_rendered_byte(type_line, 10, None, &type_hints, ByteAffinity::Caret),
        17
    );
    // Clicking anywhere inside `: Actor` (rendered bytes 9..16) snaps cleanly to `akari_end` (9).
    for rb in 9..16 {
        assert_eq!(
            rendered_byte_to_raw_byte(type_line, rb, None, &type_hints),
            akari_end
        );
    }
    // Round-trip every character after `: Actor`.
    for raw_b in 10..=type_line.len() {
        let rb = raw_byte_to_rendered_byte(type_line, raw_b, None, &type_hints, ByteAffinity::AfterAll);
        assert_eq!(rb, raw_b + ": Actor".len());
        assert_eq!(rendered_byte_to_raw_byte(type_line, rb, None, &type_hints), raw_b);
    }

    // 2. Parameter hint affinity: `.tint(255, 128, 64, 200)` with 4 parameter hints.
    let param_line = ".tint(255, 128, 64, 200)";
    let r_off = param_line.find("255").unwrap(); // 6
    let g_off = param_line.find("128").unwrap(); // 11
    let b_off = param_line.find("64").unwrap(); // 16
    let a_off = param_line.find("200").unwrap(); // 20
    let entry_param = make_open_hks_buffer(
        param_line,
        vec![
            make_hint(r_off, "red: ", InlayHintKind::Parameter, None, None),
            make_hint(g_off, "green: ", InlayHintKind::Parameter, None, None),
            make_hint(b_off, "blue: ", InlayHintKind::Parameter, None, None),
            make_hint(a_off, "alpha: ", InlayHintKind::Parameter, Some("alpha: "), None),
        ],
    );
    let param_hints = collect_line_inlay_hints(&entry_param, 0);

    // Caret at `255`'s start (`r_off = 6`) MUST sit AFTER `red: ` (rendered byte 6 + 5 = 11).
    assert_eq!(
        raw_byte_to_rendered_byte(param_line, r_off, None, &param_hints, ByteAffinity::Caret),
        11
    );
    // Clicking anywhere inside `red: ` (rendered bytes 6..11) snaps to `r_off` (6).
    for rb in 6..11 {
        assert_eq!(
            rendered_byte_to_raw_byte(param_line, rb, None, &param_hints),
            r_off
        );
    }

    // 3. Verify overlay span bounds (`collect_line_span_subrow_rects`) exclude inlay hints,
    //    and clicking past all 4 hints in `.tint(255, 128, 64, 200)` lands on the exact char!
    let mut world = World::new();
    let mut q_empty =
        world.query_filtered::<(&ComputedTextBlock, &TextLayoutInfo), With<CodeEditorLineText>>();
    let pool = CodeViewportPool::default();
    let cell_w = 8.0f32;
    let wide_w = entry_type.effective_wide_width();

    // Token highlight on `akari` `[4..9]` must end at `x = 9 * 8.0 = 72.0`, BEFORE `: Actor`!
    {
        let q_layouts = q_empty.query(&world);
        let mut rects = Vec::new();
        collect_line_span_subrow_rects(
            0,
            akari_start,
            akari_end,
            0.0,
            800.0,
            &entry_type,
            &pool,
            &q_layouts,
            cell_w,
            |sr, x0, x1| rects.push((sr, x0, x1)),
        );
        assert_eq!(rects.len(), 1);
        let (_, x0, x1) = rects[0];
        assert!((x0 - 4.0 * cell_w).abs() < 0.01);
        assert!(
            (x1 - 9.0 * cell_w).abs() < 0.01,
            "highlight on `akari` must stop right at `akari`'s end, excluding `: Actor` (got x1={x1})"
        );

        // Caret at `akari_end` matches `x1` (left of `: Actor`).
        let (caret_akari_x, _, _) = measure_line_byte_pos(
            0,
            akari_end,
            ByteAffinity::Caret,
            &entry_type,
            &pool,
            &q_layouts,
            cell_w,
        );
        assert!((caret_akari_x - 9.0 * cell_w).abs() < 0.01);

        // Token highlight on `255` `[6..9]` must start AFTER `red: ` and cover only `3 * cell_w`!
        let mut rects_255 = Vec::new();
        collect_line_span_subrow_rects(
            0,
            r_off,
            r_off + 3,
            0.0,
            800.0,
            &entry_param,
            &pool,
            &q_layouts,
            cell_w,
            |sr, x0, x1| rects_255.push((sr, x0, x1)),
        );
        let red_px = estimate_inlay_hint_pixel_width("red: ", cell_w, wide_w);
        let (_, p_x0, p_x1) = rects_255[0];
        assert!(
            (p_x0 - (6.0 * cell_w + red_px)).abs() < 0.02,
            "highlight on `255` must start AFTER `red: ` (expected {}, got {p_x0})",
            6.0 * cell_w + red_px
        );
        assert!(
            ((p_x1 - p_x0) - 3.0 * cell_w).abs() < 0.02,
            "highlight width on `255` must equal exactly 3 code cells"
        );

        // Caret at `r_off` (before `255`) sits at `p_x0` (right of `red: `).
        let (caret_255_x, _, _) = measure_line_byte_pos(
            0,
            r_off,
            ByteAffinity::Caret,
            &entry_param,
            &pool,
            &q_layouts,
            cell_w,
        );
        assert!((caret_255_x - p_x0).abs() < 0.02);

        // Clicking past all 4 hints onto each character of `200)` lands on that EXACT character!
        let preceding_hints_px = estimate_inlay_hint_pixel_width("red: ", cell_w, wide_w)
            + estimate_inlay_hint_pixel_width("green: ", cell_w, wide_w)
            + estimate_inlay_hint_pixel_width("blue: ", cell_w, wide_w)
            + estimate_inlay_hint_pixel_width("alpha: ", cell_w, wide_w);
        for (idx, expected_raw) in (a_off..param_line.len()).enumerate() {
            let char_left_x =
                estimate_text_pixel_width(&param_line[..expected_raw], cell_w, wide_w)
                    + preceding_hints_px;
            // Click at +25% into the target character cell (left half -> snaps to `expected_raw`).
            let clicked_off = hit_test_line_xy(
                0,
                char_left_x + cell_w * 0.25,
                0,
                &entry_param,
                &pool,
                &q_layouts,
                cell_w,
            );
            assert_eq!(
                clicked_off, expected_raw,
                "click #{idx} past 4 hints must land on byte {expected_raw} (`{}`), got {clicked_off}",
                &param_line[expected_raw..]
            );
            assert!(
                hit_test_inlay_hint_xy(
                    0,
                    char_left_x + cell_w * 0.25,
                    0,
                    &entry_param,
                    &pool,
                    &q_layouts,
                    cell_w,
                )
                .is_none(),
                "clicking on real argument digits must NOT report an inlay hint hit"
            );
        }

        // Clicking directly over `alpha: ` DOES report hint_index == 3!
        let alpha_hint_start_x = estimate_text_pixel_width(&param_line[..a_off], cell_w, wide_w)
            + estimate_inlay_hint_pixel_width("red: ", cell_w, wide_w)
            + estimate_inlay_hint_pixel_width("green: ", cell_w, wide_w)
            + estimate_inlay_hint_pixel_width("blue: ", cell_w, wide_w);
        let hit_alpha = hit_test_inlay_hint_xy(
            0,
            alpha_hint_start_x + 8.0,
            0,
            &entry_param,
            &pool,
            &q_layouts,
            cell_w,
        )
        .expect("expected direct hit on `alpha: ` hint");
        assert_eq!(hit_alpha.hint_index, 3);
        assert_eq!(hit_alpha.hint.label, "alpha: ");
    }

    // 4. Soft-wrap and horizontal scroll width account for inlay hint widths and invalidate on toggle.
    let mut wrap_entry = entry_param.clone();
    let raw_only_px = estimate_line_pixel_width(param_line, None, &[], cell_w, wide_w);
    let with_hints_px = estimate_line_pixel_width(param_line, None, &param_hints, cell_w, wide_w);
    assert!(with_hints_px > raw_only_px + 120.0);

    // Choose a wrap width larger than raw text (`24 * 8 = 192px`) so raw text fits on 1 row,
    // while `with_hints_px` (~383px) wraps onto 2 rows!
    wrap_entry.sync_wrap_estimates(true, 240.0, cell_w, wide_w);
    assert_eq!(wrap_entry.line_visual_rows(0), 2);
    let cols_with_hints = wrap_entry.max_visual_cols();
    assert!(cols_with_hints > param_line.len() as f32 + 15.0);
    let (_, max_sx_on) = compute_horizontal_scroll_metrics(cols_with_hints * cell_w, 260.0);
    assert!(max_sx_on > 80.0);

    // Disabling inlay hints shrinks wrapped rows back to 1 and horizontal scroll back to 0!
    wrap_entry.inlay_config.enabled = false;
    wrap_entry.sync_wrap_estimates(true, 240.0, cell_w, wide_w);
    assert_eq!(wrap_entry.line_visual_rows(0), 1);
    let cols_without_hints = wrap_entry.max_visual_cols();
    assert!((cols_without_hints - param_line.len() as f32).abs() < 0.01);
    let (_, max_sx_off) = compute_horizontal_scroll_metrics(cols_without_hints * cell_w, 260.0);
    assert_eq!(max_sx_off, 0.0);
}

#[test]
fn fast_path_large_script_unsynced_typing_shifts_downstream_hints_with_utf8_safety() {
    // Build a > 8 KB script so `after_buffer_mutated` takes the `!lsp_synced` fast path.
    let mut project = EditorProject::load_embedded_demo();
    let entry_path = project.documents.keys().next().cloned().unwrap();

    let mut large_src = String::with_capacity(LARGE_SCRIPT_FAST_PATH_BYTES + 4096);
    large_src.push_str("let 头衔 = \"序章\"\n");
    large_src.push_str("let editTarget = 42\n");
    while large_src.len() < LARGE_SCRIPT_FAST_PATH_BYTES + 512 {
        large_src.push_str("// 填充注释行以确保触发大文件快速输入防抖路径\n");
    }
    let tail_marker = "let akari = char(\"akari\")\n";
    let tail_start = large_src.len();
    large_src.push_str(tail_marker);

    project.documents.get_mut(&entry_path).unwrap().source = large_src.clone();

    let mut state = ScriptEditorState::default();
    state.load_host_catalog();
    state.open_file(&project, &entry_path, None);

    let head_ident_end = large_src.find("头衔").unwrap() + "头衔".len();
    let edit_ident_end = large_src.find("editTarget").unwrap() + "editTarget".len();
    let tail_akari_end = tail_start + "let akari".len();

    // Seed deterministic hints (above edit line, on edit line, and on untouched tail line).
    {
        let (_, entry) = state.active_entry_mut().unwrap();
        entry.set_synced_inlay_hints(vec![
            make_hint(head_ident_end, ": String", InlayHintKind::Type, Some(": String"), None),
            make_hint(edit_ident_end, ": Int", InlayHintKind::Type, Some(": Int"), None),
            make_hint(tail_akari_end, ": Actor", InlayHintKind::Type, Some(": Actor"), None),
        ]);
    }

    // 1. Type multi-byte CJK + ASCII text on line 1 (`editTarget` -> `editTarget_新 = 42 + 100`).
    {
        let (_, entry) = state.active_entry_mut().unwrap();
        entry.buffer.set_cursor(edit_ident_end, false);
        entry.buffer.insert_text("_新");
    }
    after_buffer_mutated(&mut state, &mut project, false, false);

    {
        let (_, entry) = state.active_entry().unwrap();
        assert!(!entry.lsp_synced, "must stay on debounced fast path");
        let text = entry.buffer.text();
        for h in &entry.inlay_hints {
            assert!(
                text.is_char_boundary(h.offset),
                "every hint offset must stay on a valid UTF-8 boundary"
            );
        }
        // Upstream hint is untouched:
        assert_eq!(entry.inlay_hints[0].offset, head_ident_end);
        // Identifier-extended Type hint moved to end of `editTarget_新`:
        let expected_edit_end = edit_ident_end + "_新".len();
        assert_eq!(entry.inlay_hints[1].offset, expected_edit_end);
        // Downstream untouched line shifted by exact UTF-8 byte delta (`"_新".len() == 4`)!
        assert_eq!(entry.inlay_hints[2].offset, tail_akari_end + "_新".len());
        assert_eq!(
            &text[entry.inlay_hints[2].offset - "akari".len()..entry.inlay_hints[2].offset],
            "akari"
        );
    }

    // 2. Delete the entire `let editTarget_新 = 42` binding name -> drops the deleted hint
    //    while keeping upstream and downstream hints 100% aligned!
    {
        let (_, entry) = state.active_entry_mut().unwrap();
        let line1_r = entry.buffer.line_range(1);
        entry.buffer.set_selection_range(line1_r.start, line1_r.end);
        entry.buffer.insert_text("// 已删除绑定");
    }
    after_buffer_mutated(&mut state, &mut project, false, false);

    {
        let (_, entry) = state.active_entry().unwrap();
        let text = entry.buffer.text();
        assert_eq!(entry.inlay_hints.len(), 2);
        assert_eq!(entry.inlay_hints[0].offset, head_ident_end);
        let new_tail_akari_end = text.find("let akari").unwrap() + "let akari".len();
        assert_eq!(entry.inlay_hints[1].offset, new_tail_akari_end);
    }

    // 3. Direct unit check on `Parameter` hint prefix typing & partial/full argument deletion.
    let old_call = ".tint(255, 128)";
    let new_call = ".tint(1255, 128)";
    let mut call_hints = vec![
        make_hint(6, "red: ", InlayHintKind::Parameter, None, None),
        make_hint(11, "green: ", InlayHintKind::Parameter, None, None),
    ];
    assert!(adjust_inlay_hints_for_edit(&mut call_hints, old_call, new_call));
    assert_eq!(call_hints[0].offset, 6);
    assert_eq!(call_hints[1].offset, 12);

    // Deleting `'1'` from `1255` -> `255` preserves `red: ` at offset 6, whereas deleting all of `255`
    // -> `.tint(, 128)` drops `red: ` cleanly while shifting `green: ` to `128`.
    assert!(adjust_inlay_hints_for_edit(
        &mut call_hints,
        ".tint(1255, 128)",
        ".tint(255, 128)"
    ));
    assert_eq!(call_hints.len(), 2);
    assert_eq!(call_hints[0].offset, 6);
    assert_eq!(call_hints[1].offset, 11);

    assert!(adjust_inlay_hints_for_edit(
        &mut call_hints,
        ".tint(255, 128)",
        ".tint(, 128)"
    ));
    assert_eq!(call_hints.len(), 1);
    assert_eq!(call_hints[0].label, "green: ");
    assert_eq!(call_hints[0].offset, 8);
}

#[test]
fn preference_toggles_status_bar_click_hover_tooltip_double_click_insert_and_readonly_guard_work() {
    let mut app = App::new();
    app.add_plugins((
        TaskPoolPlugin::default(),
        bevy::asset::AssetPlugin::default(),
        bevy::scene::ScenePlugin,
    ))
    .init_asset::<Font>();
    let mut hub = HubState::load();
    hub.config.code_inlay_hints = true;
    hub.config.code_inlay_type_hints = true;
    hub.config.code_inlay_parameter_hints = true;

    let mut project = EditorProject::load_embedded_demo();
    let entry_path = project.documents.keys().next().cloned().unwrap();
    let src = "let hero = char(\"akari\")\nscene.movePicture(\"p1\", 120.0, -40.0)\n";
    project.documents.get_mut(&entry_path).unwrap().source = src.to_string();

    let mut state = ScriptEditorState::default();
    state.load_host_catalog();
    state.open_file(&project, &entry_path, None);

    let hero_end = "let hero".len(); // 8
    let line1_start = src.find("scene.movePicture").unwrap();
    let y_off = src.find("-40.0").unwrap();

    app.insert_resource(AppViewMode::Workbench)
        .insert_resource(WorkbenchWorkspaceTab::Script)
        .insert_resource(PreferencesPersistence {
            save_to_disk: false,
        })
        .insert_resource(hub)
        .insert_resource(ThemeManager::default())
        .insert_resource(ButtonInput::<KeyCode>::default())
        .insert_resource(InputFocus::default())
        .insert_resource(project)
        .insert_resource(state)
        .init_resource::<Time<Real>>()
        .init_resource::<Messages<RequestRedraw>>();

    let mut win = Window::default();
    // Viewport sits at top-left (0, 0), size (800, 600).
    let mut vp_node = ComputedNode::default();
    vp_node.size = Vec2::new(800.0, 600.0);
    vp_node.inverse_scale_factor = 1.0;
    let vp_tf = UiGlobalTransform::from(bevy::math::Affine2::from_translation(Vec2::new(
        400.0, 300.0,
    )));

    let surface_ent = app
        .world_mut()
        .spawn(CodeEditorSurface)
        .observe(on_code_surface_press)
        .id();
    app.world_mut()
        .spawn((CodeEditorTextViewport, vp_node, vp_tf));
    app.world_mut()
        .spawn((CodeEditorStatusLeft, Text::new(""), TextColor(Color::NONE)));
    let pill_ent = app
        .world_mut()
        .spawn((
            CodeEditorStatusHintsToggle,
            BackgroundColor(Color::NONE),
            BorderColor::all(Color::NONE),
        ))
        .observe(on_code_status_hints_toggle_press)
        .id();
    let pill_text_ent = app
        .world_mut()
        .spawn((
            CodeEditorStatusHintsText,
            Text::new("Hints: On"),
            TextColor(Color::NONE),
        ))
        .id();
    app.world_mut()
        .spawn((CodeEditorStatusRight, Text::new("")));
    let hover_popup_ent = app
        .world_mut()
        .spawn((
            CodeEditorHoverPopup,
            Node {
                display: Display::None,
                ..default()
            },
            BackgroundColor(Color::NONE),
            BorderColor::all(Color::NONE),
        ))
        .id();
    let win_ent = app.world_mut().spawn((win.clone(), PrimaryWindow)).id();

    app.add_systems(
        Update,
        (
            sync_lsp_and_project_files,
            update_code_editor_hover,
            rebuild_code_hover_popup,
            sync_code_editor_status_bar,
        )
            .chain(),
    );

    // 1. Initial status bar shows `Hints: On`; clicking `CodeEditorStatusHintsToggle` flips to
    //    `Hints: Off` and updates `HubState.config.code_inlay_hints = false` in 1 click!
    app.update();
    assert_eq!(app.world().get::<Text>(pill_text_ent).unwrap().0, "Hints: On");

    let make_press = |entity: Entity, pos: Vec2| PointerPress {
        entity,
        pointer: Pointer::new(
            PointerId::Mouse,
            Location {
                target: NormalizedRenderTarget::None {
                    width: 800,
                    height: 600,
                },
                position: pos,
            },
        ),
        button: PointerButton::Primary,
        count: 1,
        hit: HitData::new(entity, 0.0, None, None),
    };

    app.world_mut().trigger(make_press(pill_ent, Vec2::new(700.0, 590.0)));
    app.update();
    assert!(!app.world().resource::<HubState>().config.code_inlay_hints);
    assert!(!app.world().resource::<ScriptEditorState>().inlay_hints_enabled);
    assert_eq!(app.world().get::<Text>(pill_text_ent).unwrap().0, "Hints: Off");
    {
        let st = app.world().resource::<ScriptEditorState>();
        let (_, entry) = st.active_entry().unwrap();
        assert!(collect_line_inlay_hints(entry, 0).is_empty());
        assert!(collect_line_inlay_hints(entry, 1).is_empty());
    }

    // Toggle back On via status bar pill, then verify granular `code_inlay_type_hints` vs
    // `code_inlay_parameter_hints` filtering via `HubConfig` sync!
    app.world_mut().trigger(make_press(pill_ent, Vec2::new(700.0, 590.0)));
    app.update();
    assert!(app.world().resource::<HubState>().config.code_inlay_hints);
    assert_eq!(app.world().get::<Text>(pill_text_ent).unwrap().0, "Hints: On");

    app.world_mut()
        .resource_mut::<HubState>()
        .config
        .code_inlay_type_hints = false;
    app.update();
    {
        let st = app.world().resource::<ScriptEditorState>();
        let (_, entry) = st.active_entry().unwrap();
        assert!(collect_line_inlay_hints(entry, 0).is_empty(), "Type hints hidden");
        assert_eq!(collect_line_inlay_hints(entry, 1).len(), 3, "Parameter hints still visible");
    }

    app.world_mut()
        .resource_mut::<HubState>()
        .config
        .code_inlay_type_hints = true;
    app.world_mut()
        .resource_mut::<HubState>()
        .config
        .code_inlay_parameter_hints = false;
    app.update();
    {
        let st = app.world().resource::<ScriptEditorState>();
        let (_, entry) = st.active_entry().unwrap();
        assert_eq!(collect_line_inlay_hints(entry, 0).len(), 1, "Type hints visible");
        assert!(collect_line_inlay_hints(entry, 1).is_empty(), "Parameter hints hidden");
    }

    // Re-enable both Type & Parameter hints for interactive Hover and Double-Click Insertion tests.
    app.world_mut()
        .resource_mut::<HubState>()
        .config
        .code_inlay_parameter_hints = true;
    app.update();

    // 2. Hover over `: Actor` inlay hint on line 0 (`x = CODE_PAD_X + 8 * 7.8 + 12.0`, `y = CODE_PAD_Y + 8.0`).
    let cell_w = app.world().resource::<ScriptEditorState>().cell_width;
    let type_hint_pos = Vec2::new(CODE_PAD_X + hero_end as f32 * cell_w + 12.0, CODE_PAD_Y + 8.0);
    win.set_physical_cursor_position(Some(type_hint_pos.as_dvec2()));
    *app.world_mut().get_mut::<Window>(win_ent).unwrap() = win.clone();

    app.update();
    app.world_mut()
        .resource_mut::<Time<Real>>()
        .advance_by(Duration::from_millis(350));
    app.update();

    {
        let st = app.world().resource::<ScriptEditorState>();
        let active_hover = st.hover.active.as_ref().expect("inlay hint hover active");
        assert_eq!(active_hover.signature, "Type Hint: Actor");
        let doc = active_hover.documentation.as_deref().unwrap_or("");
        assert!(
            doc.contains("Actor"),
            "expected live type hint tooltip mentioning `Actor`, got: {doc}"
        );
        assert!(
            doc.contains("Double-click to insert"),
            "insertable hint hover must include Double-click to insert prompt, got: {doc}"
        );
        assert_eq!(
            app.world().get::<Node>(hover_popup_ent).unwrap().display,
            Display::Flex
        );
    }

    // 3. Double-click directly on `: Actor` -> materializes `let hero: Actor = char("akari")`
    //    as 1 atomic Undo edit!
    app.world_mut().trigger(make_press(surface_ent, type_hint_pos));
    app.world_mut()
        .resource_mut::<Time<Real>>()
        .advance_by(Duration::from_millis(120));
    app.world_mut().trigger(make_press(surface_ent, type_hint_pos));

    {
        let st = app.world().resource::<ScriptEditorState>();
        let (_, entry) = st.active_entry().unwrap();
        assert_eq!(
            entry.buffer.line_str(0),
            "let hero: Actor = char(\"akari\")"
        );
        assert!(entry.buffer.is_collapsed(), "double-clicking hint must not leave word selected");
    }

    // Single 1-step Undo (`Cmd+Z`) reverts `let hero: Actor = char("akari")` -> `let hero = char("akari")`!
    app.world_mut().resource_scope(|world, mut st: bevy::prelude::Mut<ScriptEditorState>| {
        let mut proj = world.resource_mut::<EditorProject>();
        let (_, entry) = st.active_entry_mut().unwrap();
        assert!(entry.buffer.undo());
        assert_eq!(entry.buffer.line_str(0), "let hero = char(\"akari\")");
        after_buffer_mutated(&mut st, &mut proj, false, false);
    });

    // 4. `Alt+Click` on live suffix parameter hint `y: ` on line 1 materializes `y: -40.0` in 1 click!
    let wide_w = 13.0f32;
    let y_rel = y_off - line1_start;
    let y_hint_x = CODE_PAD_X
        + y_rel as f32 * cell_w
        + estimate_inlay_hint_pixel_width("id: ", cell_w, wide_w)
        + estimate_inlay_hint_pixel_width("x: ", cell_w, wide_w)
        + 6.0;
    let y_hint_pos = Vec2::new(y_hint_x, CODE_PAD_Y + CODE_LINE_HEIGHT + 8.0);
    app.world_mut()
        .resource_mut::<Time<Real>>()
        .advance_by(Duration::from_millis(600));
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::AltLeft);
    app.world_mut().trigger(make_press(surface_ent, y_hint_pos));
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .release(KeyCode::AltLeft);

    {
        let st = app.world().resource::<ScriptEditorState>();
        let (_, entry) = st.active_entry().unwrap();
        assert_eq!(
            entry.buffer.line_str(1),
            "scene.movePicture(\"p1\", 120.0, y: -40.0)"
        );
    }

    // 5. Read-only `builtin://dialogue.hks` guard: even if an insertable hint is present on a
    //    read-only buffer, double-clicking and `materialize_inlay_hint` MUST NOT mutate it!
    app.world_mut().resource_scope(|world, mut st: bevy::prelude::Mut<ScriptEditorState>| {
        let mut proj = world.resource_mut::<EditorProject>();
        st.open_file(&proj, "builtin://dialogue.hks", Some(1));
        assert!(st.is_active_read_only());
        let ro_before = st.active_entry().unwrap().1.buffer.text().to_string();
        st.active_entry_mut()
            .unwrap()
            .1
            .set_synced_inlay_hints(vec![make_hint(
                0,
                ": Actor",
                InlayHintKind::Type,
                Some(": Actor"),
                Some("Read-only hint"),
            )]);
        assert!(!st.materialize_inlay_hint(&mut proj, 0));
        assert_eq!(st.active_entry().unwrap().1.buffer.text(), ro_before);
    });
    let ro_before = app
        .world()
        .resource::<ScriptEditorState>()
        .active_entry()
        .unwrap()
        .1
        .buffer
        .text()
        .to_string();
    let ro_hint_pos = Vec2::new(CODE_PAD_X + 8.0, CODE_PAD_Y + 8.0);
    app.world_mut()
        .resource_mut::<Time<Real>>()
        .advance_by(Duration::from_millis(600));
    app.world_mut().trigger(make_press(surface_ent, ro_hint_pos));
    app.world_mut()
        .resource_mut::<Time<Real>>()
        .advance_by(Duration::from_millis(100));
    app.world_mut().trigger(make_press(surface_ent, ro_hint_pos));
    assert_eq!(
        app.world()
            .resource::<ScriptEditorState>()
            .active_entry()
            .unwrap()
            .1
            .buffer
            .text(),
        ro_before,
        "double-clicking an inlay hint on a read-only builtin:// buffer must NEVER mutate it"
    );
}

#[test]
fn live_host_catalog_and_lsp_populate_type_and_parameter_inlay_hints_in_open_file() {
    let mut project = EditorProject::load_embedded_demo();
    let entry_path = project.documents.keys().next().cloned().unwrap();
    let src = "let akari = char(\"akari\")\nakari.tint(255, 128, 64, 200)\n";
    project.documents.get_mut(&entry_path).unwrap().source = src.to_string();

    let mut state = ScriptEditorState::default();
    state.load_host_catalog();
    state.open_file(&project, &entry_path, None);

    let (_, entry) = state.active_entry().unwrap();
    assert!(
        entry
            .inlay_hints
            .iter()
            .any(|h| h.kind == InlayHintKind::Type && h.label == ": Actor"),
        "expected live `: Actor` type hint on `let akari = char(\"akari\")`, got: {:?}",
        entry.inlay_hints
    );
    assert!(
        entry
            .inlay_hints
            .iter()
            .any(|h| h.kind == InlayHintKind::Parameter),
        "expected live parameter hints on `.tint(255, 128, 64, 200)`, got: {:?}",
        entry.inlay_hints
    );
}

#[test]
fn large_script_hint_materialization_and_hover_sync_reject_stale_inserts_and_prevent_ghost_duplicates() {
    let mut app = App::new();
    app.add_plugins((
        TaskPoolPlugin::default(),
        bevy::asset::AssetPlugin::default(),
        bevy::scene::ScenePlugin,
    ))
    .init_asset::<Font>();

    let mut project = EditorProject::load_embedded_demo();
    let entry_path = project.documents.keys().next().cloned().unwrap();

    // Build a > 8 KB (`LARGE_SCRIPT_FAST_PATH_BYTES`) script so ordinary edits take `!lsp_synced`.
    let mut src = String::with_capacity(LARGE_SCRIPT_FAST_PATH_BYTES + 2048);
    src.push_str("fn plot(a: Int, b: Int, c: Int = 0) {}\n");
    src.push_str("let hero = char(\"akari\")\n");
    src.push_str("plot(10, 20)\n");
    while src.len() < LARGE_SCRIPT_FAST_PATH_BYTES + 512 {
        src.push_str("// large script padding line to exercise > 8 KB debounced fast path\n");
    }
    project.documents.get_mut(&entry_path).unwrap().source = src.clone();

    let mut state = ScriptEditorState::default();
    state.load_host_catalog();
    state.indexed_project_root = Some(project.root.clone());
    state.indexed_project_revision = project.revision;
    state.open_file(&project, &entry_path, None);

    // 1. Materializing `: Actor` on `> 8 KB` script immediately syncs LSP on the same call:
    //    no duplicate ghost `: Actor` hint survives, and line 1 becomes `let hero: Actor = char("akari")`.
    let type_idx = state
        .active_entry()
        .unwrap()
        .1
        .inlay_hints
        .iter()
        .position(|h| h.kind == InlayHintKind::Type && h.label == ": Actor")
        .expect("initial `: Actor` hint on > 8 KB script");
    assert!(state.materialize_inlay_hint(&mut project, type_idx));
    {
        let (_, entry) = state.active_entry().unwrap();
        assert_eq!(entry.buffer.line_str(1), "let hero: Actor = char(\"akari\")");
        assert!(
            entry.lsp_synced,
            "materialize_inlay_hint must immediately refresh LSP even on > 8 KB scripts"
        );
        assert!(
            !entry
                .inlay_hints
                .iter()
                .any(|h| h.kind == InlayHintKind::Type && h.label == ": Actor"),
            "materialized `: Actor` hint must vanish immediately with zero ghost duplicate"
        );
    }

    // 2. Append unsynced `, 30` to `plot(10, 20)` -> `plot(10, 20, 30)` (`!entry.lsp_synced`).
    //    Pre-debounce `b: ` still carries stale `insert_text: Some("b: ")`, which MUST NOT be
    //    inserted (and hover dwell MUST sync LSP and omit `"Double-click to insert"`!).
    {
        let (_, entry) = state.active_entry_mut().unwrap();
        let line2_end = entry.buffer.line_range(2).end;
        // Insert `, 30` right before `)` at `line2_end - 1`.
        entry.buffer.set_cursor(line2_end - 1, false);
        entry.buffer.insert_text(", 30");
    }
    after_buffer_mutated(&mut state, &mut project, false, false);
    let stale_b_idx = {
        let (_, entry) = state.active_entry().unwrap();
        assert!(!entry.lsp_synced, "typing `, 30` on > 8 KB script stays `!lsp_synced`");
        assert_eq!(entry.buffer.line_str(2), "plot(10, 20, 30)");
        let idx = entry
            .inlay_hints
            .iter()
            .position(|h| h.label == "b: ")
            .expect("shifted `b: ` hint present while `!lsp_synced`");
        assert_eq!(
            entry.inlay_hints[idx].insert_text.as_deref(),
            Some("b: "),
            "pre-sync fast-path hint still holds stale insert_text before sync guard"
        );
        idx
    };

    // First verify hover dwell on `!lsp_synced` `b: ` syncs LSP and suppresses `"Double-click to insert"`,
    // so test hover BEFORE `materialize_inlay_hint` by cloning/using ECS app:
    let mut vp_node = ComputedNode::default();
    vp_node.size = Vec2::new(800.0, 600.0);
    vp_node.inverse_scale_factor = 1.0;
    let vp_tf = UiGlobalTransform::from(bevy::math::Affine2::from_translation(Vec2::new(
        400.0, 300.0,
    )));
    app.insert_resource(AppViewMode::Workbench)
        .insert_resource(WorkbenchWorkspaceTab::Script)
        .insert_resource(ThemeManager::default())
        .insert_resource(project)
        .insert_resource(state)
        .init_resource::<Time<Real>>()
        .init_resource::<Messages<RequestRedraw>>();
    app.world_mut()
        .spawn((CodeEditorTextViewport, vp_node, vp_tf));
    app.world_mut().spawn((
        CodeEditorHoverPopup,
        Node {
            display: Display::None,
            ..default()
        },
        BackgroundColor(Color::NONE),
        BorderColor::all(Color::NONE),
    ));
    let mut win = Window::default();
    // Compute pointer coordinates directly over `b: ` on line 2 (`plot(a: 10, b: 20, 30)`).
    let cell_w = app.world().resource::<ScriptEditorState>().cell_width;
    let wide_w = 13.0f32;
    let b_rel = "plot(10, ".len();
    let b_hint_x = CODE_PAD_X
        + b_rel as f32 * cell_w
        + estimate_inlay_hint_pixel_width("a: ", cell_w, wide_w)
        + 4.0;
    let b_hint_pos = Vec2::new(b_hint_x, CODE_PAD_Y + 2.0 * CODE_LINE_HEIGHT + 8.0);
    win.set_physical_cursor_position(Some(b_hint_pos.as_dvec2()));
    app.world_mut().spawn((win, PrimaryWindow));
    app.add_systems(
        Update,
        (update_code_editor_hover, rebuild_code_hover_popup).chain(),
    );

    // Before hover dwell completes, also verify `materialize_inlay_hint` on an `!lsp_synced` copy
    // rejects stale `b: ` insertion!
    app.world_mut().resource_scope(|world, mut st: bevy::prelude::Mut<ScriptEditorState>| {
        let mut proj = world.resource_mut::<EditorProject>();
        assert!(
            !st.materialize_inlay_hint(&mut proj, stale_b_idx),
            "must reject stale `b: ` insert_text after `, 30` was appended"
        );
        assert_eq!(
            st.active_entry().unwrap().1.buffer.line_str(2),
            "plot(10, 20, 30)",
            "buffer must NOT be corrupted into invalid `plot(10, b: 20, 30)`"
        );
    });

    // Re-create the `!lsp_synced` state by deleting `, 30` and appending `, 40` via fast-path edit,
    // then verify hover dwell on `!lsp_synced` `b: ` syncs LSP and omits `"Double-click to insert"`.
    app.world_mut().resource_scope(|world, mut st: bevy::prelude::Mut<ScriptEditorState>| {
        let mut proj = world.resource_mut::<EditorProject>();
        {
            let (_, entry) = st.active_entry_mut().unwrap();
            let l2 = entry.buffer.line_range(2);
            entry.buffer.set_selection_range(l2.end - 5, l2.end - 1);
            entry.buffer.backspace();
            assert_eq!(entry.buffer.line_str(2), "plot(10, 20)");
        }
        after_buffer_mutated(&mut st, &mut proj, false, false);
        st.ensure_active_lsp_synced();
        // Now back at synced `plot(10, 20)` where `b: ` HAS `insert_text: Some("b: ")`.
        // Append `, 40` without syncing so `b: ` again holds stale `insert_text: Some("b: ")`!
        {
            let (_, entry) = st.active_entry_mut().unwrap();
            let l2_end = entry.buffer.line_range(2).end;
            entry.buffer.set_cursor(l2_end - 1, false);
            entry.buffer.insert_text(", 40");
            assert_eq!(entry.buffer.line_str(2), "plot(10, 20, 40)");
        }
        after_buffer_mutated(&mut st, &mut proj, false, false);
        assert!(!st.active_entry().unwrap().1.lsp_synced);
    });

    app.update();
    app.world_mut()
        .resource_mut::<Time<Real>>()
        .advance_by(Duration::from_millis(350));
    app.update();
    {
        let st = app.world().resource::<ScriptEditorState>();
        assert!(st.active_entry().unwrap().1.lsp_synced);
        let active_hover = st.hover.active.as_ref().expect("hover on `b: ` active");
        assert_eq!(active_hover.signature, "Parameter Hint: b");
        let doc = active_hover.documentation.as_deref().unwrap_or("");
        assert!(
            !doc.contains("Double-click to insert"),
            "hover on non-suffix `b: ` after unsynced `, 40` must NOT show Double-click to insert, got: {doc}"
        );
    }

    // 3. Sequential suffix materialization (`c: ` then `b: `) works back-to-back on `> 8 KB` script!
    app.world_mut().resource_scope(|world, mut st: bevy::prelude::Mut<ScriptEditorState>| {
        let mut proj = world.resource_mut::<EditorProject>();
        let c_idx = st
            .active_entry()
            .unwrap()
            .1
            .inlay_hints
            .iter()
            .position(|h| h.label == "c: ")
            .expect("`c: ` hint on 40");
        assert!(st.materialize_inlay_hint(&mut proj, c_idx));
        assert_eq!(
            st.active_entry().unwrap().1.buffer.line_str(2),
            "plot(10, 20, c: 40)"
        );

        // Immediately on the next step (zero 160ms wait!), `b: ` is now eligible and materializes!
        let b_idx = st
            .active_entry()
            .unwrap()
            .1
            .inlay_hints
            .iter()
            .position(|h| h.label == "b: ")
            .expect("`b: ` hint on 20");
        assert!(
            st.materialize_inlay_hint(&mut proj, b_idx),
            "preceding `b: ` must immediately become insertable after `c: ` materializes"
        );
        assert_eq!(
            st.active_entry().unwrap().1.buffer.line_str(2),
            "plot(10, b: 20, c: 40)"
        );
    });
}
