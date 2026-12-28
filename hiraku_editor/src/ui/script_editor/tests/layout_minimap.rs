use super::super::minimap::{palette_highlight_rgba, render_code_minimap_rgba};
use super::super::overlays::{bracket_pair_highlight_spans, selection_gutter_line_range};
use super::super::pointer_input::{
    apply_drag_selection, compute_horizontal_scroll_metrics, compute_minimap_lens_geometry,
    scrollbar_thumb_metrics,
};
use super::super::state::{
    DirectionalScrollLock, MouseSelectMode, OpenCodeBuffer, WrapCacheKey, estimate_line_pixel_width,
};
use super::super::text_layout::{
    ByteAffinity, expected_rendered_line_len, raw_byte_to_rendered_byte, rendered_byte_to_raw_byte,
};
use super::super::{
    CODE_LINE_HEIGHT, CODE_PAD_X, CODE_PAD_Y, CODE_SCROLL_X_RIGHT_MARGIN, DEFAULT_WIDE_CELL_WIDTH,
    MINIMAP_TEX_WIDTH,
};
use crate::model::code_buffer::{BracketPairMatch, CodeBuffer};
use crate::theme::{EditorPalette, colors};
use hiraku_lsp::{DocumentKind, HighlightKind, InlayHintConfig, highlight_range};

    #[test]
    fn word_and_line_drag_selection_and_rendered_byte_mapping_are_exact() {
        let mut buf = CodeBuffer::new("let greeting = \"你好，世界\"\nstory.goto(@ch01.scene)\n");
        let greet_mid = buf.text().find("greeting").unwrap() + 3;
        let word_base = buf.word_range_at(greet_mid);
        buf.set_selection_range(word_base.start, word_base.end);
        assert_eq!(buf.selected_text(), Some("greeting"));

        // Dragging forward in Word mode extends by whole words.
        let world_off = buf.text().find("世界").unwrap() + 3;
        assert!(apply_drag_selection(
            &mut buf,
            &MouseSelectMode::Word(word_base.clone()),
            world_off
        ));
        assert_eq!(buf.selected_text(), Some("greeting = \"你好，世界"));

        // Dragging backward in Word mode anchors at base.end and extends left by whole words.
        let let_off = 1;
        assert!(apply_drag_selection(
            &mut buf,
            &MouseSelectMode::Word(word_base),
            let_off
        ));
        assert_eq!(buf.selected_text(), Some("let greeting"));

        // Triple-click Line mode selects entire first line and drags by full lines.
        let line0 = buf.line_range_with_newline_at(greet_mid);
        buf.set_selection_range(line0.start, line0.end);
        assert_eq!(buf.selected_text(), Some("let greeting = \"你好，世界\"\n"));
        assert_eq!(selection_gutter_line_range(&buf, 1), (0, 0));
        let line1_mid = buf.text().find("scene").unwrap();
        assert!(apply_drag_selection(
            &mut buf,
            &MouseSelectMode::Line(line0),
            line1_mid
        ));
        assert_eq!(
            buf.selected_text(),
            Some("let greeting = \"你好，世界\"\nstory.goto(@ch01.scene)\n")
        );
        assert_eq!(selection_gutter_line_range(&buf, 2), (0, 1));

        // Raw <-> rendered byte round-trip with tabs, CJK, and active IME preedit.
        let line = "\t\"你好\"";
        let pre_off = line.find("好").unwrap();
        let pre = Some((pre_off, "nihao"));
        assert_eq!(expected_rendered_line_len(line, pre, &[]), line.len() + 3 + 5);
        assert_eq!(
            raw_byte_to_rendered_byte(line, pre_off, pre, &[], ByteAffinity::CaretBeforePreedit),
            4 + 1 + 3
        );
        assert_eq!(
            raw_byte_to_rendered_byte(line, pre_off, pre, &[], ByteAffinity::Caret),
            4 + 1 + 3 + 5
        );
        assert_eq!(
            rendered_byte_to_raw_byte(line, 4 + 1 + 3 + 5, pre, &[]),
            pre_off
        );
        // Clicking after the tab's 2nd space snaps past `\t`.
        assert_eq!(rendered_byte_to_raw_byte(line, 1, None, &[]), 0);
        assert_eq!(rendered_byte_to_raw_byte(line, 3, None, &[]), 1);
    }

    #[test]
    fn code_minimap_lens_geometry_and_rasterizer_align_short_and_long_files() {
        let total_h = |n: usize| n as f32 * CODE_LINE_HEIGHT + CODE_PAD_Y * 2.0;
        // 1. Short file (18 lines in 600px viewport): fits without scrolling, lens sits at top.
        let (top, h, travel, mm_scroll, max_sy) =
            compute_minimap_lens_geometry(18, total_h(18), 0.0, 600.0);
        assert_eq!(top, 0.0);
        assert!((h - 90.0).abs() < 0.01);
        assert_eq!(travel, 0.0);
        assert_eq!(mm_scroll, 0.0);
        assert_eq!(max_sy, 0.0);

        // 2. Medium file (100 lines -> doc_minimap_h = 308px <= 600px): canvas doesn't scroll,
        //    lens stops right at the bottom of the 100-line miniature code (top + h == 308px).
        let (top, h, travel, mm_scroll, max_sy) =
            compute_minimap_lens_geometry(100, total_h(100), 9999.0, 600.0);
        assert!(max_sy > 1000.0);
        assert_eq!(mm_scroll, 0.0);
        assert!((top - travel).abs() < 0.01);
        assert!((top + h - 308.0).abs() < 0.01);

        // 3. Long file (2000 lines -> doc_minimap_h = 6008px > 600px): proportional canvas scroll
        //    keeps the miniature line at `lens_top` aligned with `scroll_y` across all positions.
        let (_, _, _, _, max_sy_long) =
            compute_minimap_lens_geometry(2000, total_h(2000), 0.0, 600.0);
        let mid_sy = max_sy_long * 0.5;
        let (top_mid, h_mid, _, mm_mid, _) =
            compute_minimap_lens_geometry(2000, total_h(2000), mid_sy, 600.0);
        assert!((top_mid - (600.0 - h_mid) * 0.5).abs() < 0.05);
        assert!(mm_mid > 2500.0);

        // 4. Rasterizer draws toned-down syntax pills for tokens and leaves whitespace transparent.
        let src = "fn demo() {\n    let flag = true\n}\n";
        let entry = OpenCodeBuffer {
            kind: DocumentKind::Hks,
            buffer: CodeBuffer::new(src),
            diagnostics: Vec::new(),
            highlights: highlight_range(src, 0..src.len()),
            text_templates: Vec::new(),
            inlay_hints: Vec::new(),
            inlay_hints_text: String::new(),
            inlay_hints_rev: 0,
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
        };
        let dark = EditorPalette::dark();
        let bright = EditorPalette::bright();
        assert_eq!(palette_highlight_rgba(&dark, HighlightKind::Keyword)[3], 94);
        assert_eq!(palette_highlight_rgba(&bright, HighlightKind::Keyword)[3], 104);
        assert_eq!(palette_highlight_rgba(&dark, HighlightKind::Comment)[3], 58);

        let rgba = render_code_minimap_rgba(
            &entry,
            &dark,
            1,
            0,
            MINIMAP_TEX_WIDTH,
            120,
        );
        assert_eq!(rgba.len(), (MINIMAP_TEX_WIDTH * 120 * 4) as usize);
        let non_zero_pixels = rgba
            .chunks_exact(4)
            .filter(|px| (80..=115).contains(&px[3]))
            .count();
        assert!(
            non_zero_pixels > 40,
            "expected toned-down syntax token pills in minimap texture, got {non_zero_pixels}"
        );
        assert!(
            rgba.chunks_exact(4).all(|px| px[3] <= 115),
            "minimap syntax pills and active-line rule must stay softly toned down"
        );
    }

    #[test]
    fn directional_cone_lock_and_soft_wrap_prefix_index_behave_accurately() {
        // 1. Swipe within ±30° of vertical locks onto Vertical (`dx = 0`) across the gesture.
        let mut lock = DirectionalScrollLock::default();
        let (fx, fy) = lock.filter_pixel_delta(1.00, 1.5, 18.0);
        assert_eq!(fx, 0.0);
        assert_eq!(fy, 18.0);
        // Subsequent momentum frame with slightly larger lateral noise stays locked to Vertical.
        let (fx2, fy2) = lock.filter_pixel_delta(1.016, 4.0, 12.0);
        assert_eq!(fx2, 0.0);
        assert_eq!(fy2, 12.0);

        // 2. After > 140ms idle pause, a horizontal swipe locks onto Horizontal (`dy = 0`).
        let (hx, hy) = lock.filter_pixel_delta(1.30, -20.0, 3.0);
        assert_eq!(hx, -20.0);
        assert_eq!(hy, 0.0);

        // 3. Intentional ~45° diagonal swipe after idle reset enters FreeDiagonal (2D panning).
        let (dx, dy) = lock.filter_pixel_delta(1.60, 14.0, 15.0);
        assert_eq!(dx, 14.0);
        assert_eq!(dy, 15.0);

        // 4. Soft word-wrap prefix-sum row map maps document Y <-> `(line, sub_row)` cleanly.
        let src = "short\n\"这是一句在窄视口下会自动折成多行显示的超长中文视觉小说剧本台词测试\"\nafter\n";
        let mut entry = OpenCodeBuffer {
            kind: DocumentKind::Hks,
            buffer: CodeBuffer::new(src),
            diagnostics: Vec::new(),
            highlights: Vec::new(),
            text_templates: Vec::new(),
            inlay_hints: Vec::new(),
            inlay_hints_text: String::new(),
            inlay_hints_rev: 0,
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
        };
        entry.sync_wrap_estimates(true, 160.0, 8.0, DEFAULT_WIDE_CELL_WIDTH);
        assert_eq!(entry.line_visual_rows(0), 1);
        let wrapped_rows = entry.line_visual_rows(1);
        assert!(wrapped_rows >= 3, "expected >= 3 wrapped rows, got {wrapped_rows}");
        assert_eq!(entry.line_visual_rows(2), 1);
        // Line 2 starts after line 0 (1 row) + line 1 (`wrapped_rows` rows).
        assert_eq!(
            entry.line_top_doc_y(2),
            CODE_PAD_Y + (1 + wrapped_rows) as f32 * CODE_LINE_HEIGHT
        );
        assert_eq!(entry.doc_y_to_line_and_subrow(CODE_LINE_HEIGHT * 2.5), (1, 1));
        assert_eq!(
            entry.doc_y_to_line_and_subrow((1 + wrapped_rows) as f32 * CODE_LINE_HEIGHT + 4.0),
            (2, 0)
        );
    }

    #[test]
    fn soft_wrap_preserves_exact_parley_row_counts_and_stable_doc_y_across_edits() {
        // 1. Direct pixel estimation uses `narrow_cols * cell_w + wide_chars * wide_w`, avoiding
        //    the ~20% `2.0 * cell_w` overestimate on CJK dialogue lines.
        let cjk_line = "    narrator(\"晨光洒在石板街道上，微风轻轻吹过树梢与窗台，远处传来清脆悠扬的钟声。\")";
        let px_est = estimate_line_pixel_width(cjk_line, None, &[], 7.8, 13.0);
        // 16 ASCII chars * 7.8 + 34 fullwidth/CJK chars * 13.0 = 124.8 + 442.0 = 566.8px
        // (vs old 2.0 * 7.8 = 15.6px per CJK char -> 655.2px, which overflowed a 600px wrap width!).
        assert!((px_est - 566.8).abs() < 0.05, "unexpected px_est={px_est}");

        // 2. Build a multi-line script with CJK dialogue lines above and below an active edit line,
        //    record exact Parley-measured sub-row counts on visible lines, and verify typing,
        //    IME preedit, newline splits, and deletions on a later line NEVER clobber untouched
        //    exact row counts or cause a 1-frame `line_top_doc_y` jump!
        let mut lines = Vec::new();
        for idx in 0..8 {
            lines.push(format!(
                "    speaker(\"第{idx}段剧本台词：清晨的阳光穿过云层照亮了宁静的小镇广场与钟楼。\")"
            ));
        }
        lines.push("    let counter = 1".to_string()); // line 8: active editing line
        lines.push("    speaker(\"结尾台词：夜幕降临之后，灯火依旧温暖而明亮。\")".to_string()); // line 9
        let src = lines.join("\n") + "\n";

        let mut entry = OpenCodeBuffer {
            kind: DocumentKind::Hks,
            buffer: CodeBuffer::new(&src),
            diagnostics: Vec::new(),
            highlights: Vec::new(),
            text_templates: Vec::new(),
            inlay_hints: Vec::new(),
            inlay_hints_text: String::new(),
            inlay_hints_rev: 0,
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
            disk_source: src,
        };

        let wrap_w = 540.0;
        entry.sync_wrap_estimates(true, wrap_w, 7.8, 13.0);

        // Simulate Parley finishing shaping visible CJK lines above & below line 8 with exact row counts
        // (intentionally distinct from unshaped estimates on lines 0..4 to prove exact values stick).
        for idx in 0..8 {
            let exact_rows = if idx % 2 == 0 { 2 } else { 3 };
            entry.record_exact_wrapped_rows(idx, exact_rows);
        }
        entry.record_exact_wrapped_rows(9, 2);
        entry.rebuild_wrap_prefix();

        assert!(entry.wrap_line_exact[..8].iter().all(|&e| e));
        assert!(entry.wrap_line_exact[9]);
        let stable_edit_line_y = entry.line_top_doc_y(8);

        // Move cursor to end of line 8 and type several characters one by one.
        let line8_end = entry.buffer.line_range(8).end;
        entry.buffer.set_cursor(line8_end, false);
        for ch in [" + ", "2", "0", "4", "8"] {
            entry.buffer.insert_text(ch);
            entry.sync_wrap_estimates(true, wrap_w, 7.8, 13.0);
            assert!(
                entry.wrap_line_exact[..8].iter().all(|&e| e),
                "typing on line 8 must preserve wrap_line_exact on all untouched lines above"
            );
            assert_eq!(entry.line_visual_rows(0), 2);
            assert_eq!(entry.line_visual_rows(1), 3);
            assert!(
                entry.wrap_line_exact[9],
                "typing on line 8 must preserve wrap_line_exact on untouched lines below"
            );
            assert_eq!(entry.line_visual_rows(9), 2);
            assert_eq!(
                entry.line_top_doc_y(8),
                stable_edit_line_y,
                "line_top_doc_y of the edited line must not jump by even 1 frame!"
            );
        }

        // Active-line IME preedit transitions re-evaluate line 8 cleanly without disturbing lines 0..8.
        entry.buffer.preedit = Some(
            " // 这是一段很长的输入法预编辑候选文本用于跨行折行测试，确保当前行立即响应预编辑宽度变化".to_string(),
        );
        entry.sync_wrap_estimates(true, wrap_w, 7.8, 13.0);
        assert!(entry.wrap_line_exact[..8].iter().all(|&e| e));
        assert_eq!(entry.line_top_doc_y(8), stable_edit_line_y);
        assert!(entry.line_visual_rows(8) >= 2);
        // Simulate Parley shaping line 8 while preedit is active, then cancelling preedit.
        entry.record_exact_wrapped_rows(8, 3);
        entry.rebuild_wrap_prefix();
        assert!(entry.wrap_line_exact[8]);
        entry.buffer.preedit = None;
        entry.sync_wrap_estimates(true, wrap_w, 7.8, 13.0);
        assert!(
            !entry.wrap_line_exact[8],
            "clearing IME preedit must change line 8 wrap hash and drop the preedit-only exact count"
        );
        assert_eq!(entry.line_visual_rows(8), 1);
        assert_eq!(entry.line_top_doc_y(8), stable_edit_line_y);

        // Pressing Enter splits line 8 -> lines 8 & 9, shifting old line 9 to line 10 while
        // preserving exact Parley row counts on both prefix (0..8) and shifted suffix (line 10)!
        entry.buffer.insert_newline_auto_indent();
        entry.sync_wrap_estimates(true, wrap_w, 7.8, 13.0);
        assert!(entry.wrap_line_exact[..8].iter().all(|&e| e));
        assert_eq!(entry.line_top_doc_y(8), stable_edit_line_y);
        assert!(entry.wrap_line_exact[10]);
        assert_eq!(entry.line_visual_rows(10), 2);

        // Deleting/undoing the split line shifts line 10 back to line 9 while still preserving
        // every untouched exact Parley row count above and below!
        assert!(entry.buffer.undo());
        entry.sync_wrap_estimates(true, wrap_w, 7.8, 13.0);
        assert!(entry.wrap_line_exact[..8].iter().all(|&e| e));
        assert_eq!(entry.line_top_doc_y(8), stable_edit_line_y);
        assert!(entry.wrap_line_exact[9]);
        assert_eq!(entry.line_visual_rows(9), 2);

        // Calibrating `cell_w` / `wide_w` updates unshaped estimates without wiping `wrap_line_exact`.
        entry.sync_wrap_estimates(true, wrap_w, 7.75, 13.2);
        assert!(entry.wrap_line_exact[..8].iter().all(|&e| e));
        assert!(entry.wrap_line_exact[9]);
        assert_eq!(entry.line_top_doc_y(8), stable_edit_line_y);

        // Only changing `wrap_w` (or toggling `word_wrap`) invalidates `wrap_line_exact`.
        entry.sync_wrap_estimates(true, wrap_w + 80.0, 7.75, 13.2);
        assert!(entry.wrap_line_exact.iter().all(|&e| !e));
    }

    #[test]
    fn horizontal_scroll_bound_and_scrollbar_metrics_clamp_cleanly() {
        let buf = CodeBuffer::new("let x = 1\n\"中文台词测试\"\n");
        // Line 1: 9 cols; Line 2: 2 quotes + 6 CJK chars * 2 = 14 cols.
        assert_eq!(buf.max_line_visual_width(), 14.0);

        // When all lines fit inside the viewport, max_scroll_x is strictly 0 and scrollbar hides.
        let (total_w, max_scroll_x) = compute_horizontal_scroll_metrics(14.0 * 7.8, 400.0);
        assert_eq!(max_scroll_x, 0.0);
        assert!(scrollbar_thumb_metrics(total_w, 400.0, 386.0).is_none());

        // When a long line overflows the viewport, max_scroll_x caps rightward scroll with margin.
        let (total_w, max_scroll_x) = compute_horizontal_scroll_metrics(1200.0, 400.0);
        assert_eq!(total_w, 1200.0 + CODE_PAD_X + CODE_SCROLL_X_RIGHT_MARGIN);
        assert_eq!(max_scroll_x, total_w - 400.0);
        let (thumb_w, max_s) = scrollbar_thumb_metrics(total_w, 400.0, 386.0).unwrap();
        assert!((max_s - max_scroll_x).abs() < 0.01);
        assert!(thumb_w >= 24.0 && thumb_w < 386.0);
    }

    #[test]
    fn empty_bracket_pairs_merge_into_single_highlight_span() {
        let (spans, count, bg, border) =
            bracket_pair_highlight_spans(BracketPairMatch::Matched { open: 4, close: 5 }, None);
        assert_eq!(count, 1);
        assert_eq!(&spans[..count], &[4..6]);
        assert_eq!(bg, colors::CODE_BRACKET_MATCH_BG);
        assert_eq!(border, colors::CODE_BRACKET_MATCH_BORDER);

        // Active IME preedit right between `(` and `)` visually separates them into two boxes.
        let (spans, count, _, _) =
            bracket_pair_highlight_spans(BracketPairMatch::Matched { open: 4, close: 5 }, Some(5));
        assert_eq!(count, 2);
        assert_eq!(&spans[..count], &[4..5, 5..6]);

        // Preedit elsewhere keeps the empty pair merged.
        let (spans, count, _, _) =
            bracket_pair_highlight_spans(BracketPairMatch::Matched { open: 4, close: 5 }, Some(2));
        assert_eq!(count, 1);
        assert_eq!(&spans[..count], &[4..6]);

        // Non-empty pairs (including whitespace or newlines between them) remain two separate boxes.
        let (spans, count, _, _) =
            bracket_pair_highlight_spans(BracketPairMatch::Matched { open: 4, close: 6 }, None);
        assert_eq!(count, 2);
        assert_eq!(&spans[..count], &[4..5, 6..7]);

        let (spans, count, bg, border) =
            bracket_pair_highlight_spans(BracketPairMatch::Unmatched { pos: 9 }, None);
        assert_eq!(count, 1);
        assert_eq!(&spans[..count], &[9..10]);
        assert_eq!(bg, colors::CODE_BRACKET_MISMATCH_BG);
        assert_eq!(border, colors::CODE_BRACKET_MISMATCH_BORDER);
    }
