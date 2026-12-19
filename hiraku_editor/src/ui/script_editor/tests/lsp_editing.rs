use super::super::completion::accept_selected_completion;
use super::super::host_symbols::build_host_completion_symbols;
use super::super::keyboard_ime::after_buffer_mutated;
use super::super::lsp::canonical_module_name;
use super::super::state::ScriptEditorState;
use super::super::tabs::format_active_code_buffer;
use crate::model::EditorProject;
use hiraku_lsp::{DocumentKind, HighlightKind, LanguageService};
use std::collections::BTreeSet;

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn partial_hson_save_refreshes_tabs_tree_and_character_assets() {
        use std::fs;

        let id = bevy::asset::uuid::Uuid::new_v4();
        let workspace = std::env::temp_dir().join(format!("hiraku-partial-{id}"));
        fs::create_dir(&workspace).unwrap();
        let mut project = EditorProject::load_directory(&workspace);
        let mut state = ScriptEditorState::default();
        for path in ["characters/a.hson", "characters/b.hson"] {
            state.edit_file_for_test(&mut project, path, "{}");
        }
        // Block the second write regardless of the hash map's iteration order.
        let paths: Vec<_> = state.buffers.keys().cloned().collect();
        fs::create_dir_all(project.root.join(&paths[1])).unwrap();
        state.tabs_dirty = false;
        state.tree_dirty = false;
        let revision = project.assets_revision;

        let error = state.save_dirty_hson_buffers(&mut project).unwrap_err();
        assert!(error.contains(&paths[1]));
        assert!(!state.buffers[&paths[0]].dirty);
        assert!(state.buffers[&paths[1]].dirty);
        assert!(state.tabs_dirty && state.tree_dirty);
        assert_ne!(project.assets_revision, revision);
        fs::remove_dir_all(workspace).unwrap();
    }

    #[test]
    fn host_completion_catalog_includes_story_ui_and_fluent_methods() {
        let symbols = build_host_completion_symbols();
        let names: BTreeSet<&str> = symbols.iter().map(|s| s.name.as_str()).collect();
        assert!(names.contains("char"), "missing char constructor");
        assert!(names.contains("Actor.pose"), "missing Actor.pose method");
        assert!(names.contains("ActorBuilder.pose"), "missing ActorBuilder.pose method");
        assert!(names.contains("ActorBuilder.at"), "missing ActorBuilder.at method");
        assert!(names.contains("bg"), "missing bg constructor");
        assert!(names.contains("column"), "missing lowercase UI column");
        assert!(names.contains("story.goto"), "missing story.goto");
        assert!(
            !names.contains("Column") && !names.contains("wait") && !names.contains("char.pose"),
            "legacy hardcoded aliases should be removed"
        );
    }

    #[test]
    fn canonical_module_name_normalizes_hyphens_and_preserves_directory_prefix() {
        assert_eq!(
            canonical_module_name("scripts/ch01/b101-end.hks").as_deref(),
            Some("scripts.ch01.b101_end")
        );
        assert_eq!(
            canonical_module_name("ui/load-grid.hks").as_deref(),
            Some("ui.load_grid")
        );
        assert_eq!(
            canonical_module_name("startup.hks").as_deref(),
            Some("startup")
        );
        assert_eq!(canonical_module_name("project.hson"), None);
    }

    #[test]
    fn lsp_service_completes_fluent_methods_using_editor_host_catalog() {
        let mut svc = LanguageService::new();
        svc.set_host_symbols(build_host_completion_symbols());

        // Single-step constructor -> Actor -> Actor.pose
        let src = "char(\"hero\").po";
        svc.open_or_update("scripts/entry.hks", DocumentKind::Hks, src);
        let items = svc.complete("scripts/entry.hks", src.len());
        assert!(items.iter().any(|i| i.label == "pose"), "items: {items:?}");

        // Multi-step chain -> Actor -> ActorBuilder -> ActorBuilder.scale
        let chain = "char(\"hero\").pose(\"smile\").sc";
        svc.open_or_update("scripts/entry.hks", DocumentKind::Hks, chain);
        let chain_items = svc.complete("scripts/entry.hks", chain.len());
        assert!(
            chain_items.iter().any(|i| i.label == "scale"),
            "chain_items: {chain_items:?}"
        );

        // Bound variable inferred from constructor -> Actor -> Actor.pose
        let bound = "let hero = char(\"hero\")\nhero.po";
        svc.open_or_update("scripts/entry.hks", DocumentKind::Hks, bound);
        let bound_items = svc.complete("scripts/entry.hks", bound.len());
        assert!(
            bound_items.iter().any(|i| i.label == "pose"),
            "bound_items: {bound_items:?}"
        );
    }

    #[test]
    fn end_to_end_edit_completion_accept_highlight_and_format_syncs_to_project() {
        let mut project = EditorProject::load_embedded_demo();
        let entry_path = project
            .documents
            .keys()
            .next()
            .cloned()
            .expect("demo has at least one script");

        let mut state = ScriptEditorState::default();
        state.service.set_host_symbols(build_host_completion_symbols());
        state.host_symbols_loaded = true;
        state.open_file(&project, &entry_path, None);

        // Replace buffer with an incomplete fluent chain, trigger LSP completion, and accept `pose`.
        if let Some((_, entry)) = state.active_entry_mut() {
            entry.buffer.replace_all_text("fn demo() {\nchar(\"hero\").po", false);
            let end = entry.buffer.text().len();
            entry.buffer.set_cursor(end, false);
        }
        after_buffer_mutated(&mut state, &mut project, true, false);
        assert!(state.completion.open, "completion popup should open on `po`");
        let pose_idx = state
            .completion
            .items
            .iter()
            .position(|i| i.label == "pose")
            .expect("`pose` candidate present");
        state.completion.selected = pose_idx;
        assert!(accept_selected_completion(&mut state, &mut project));

        let text_after = state.active_entry().unwrap().1.buffer.text().to_string();
        assert_eq!(text_after, "fn demo() {\nchar(\"hero\").pose");
        // Flush debounced edit into EditorProject and verify synchronization.
        assert!(state.flush_pending_edits(&mut project));
        assert_eq!(project.documents[&entry_path].source, text_after);
        assert!(project.documents[&entry_path].dirty);

        // Typing inside a string literal should NOT auto-open code completion.
        if let Some((_, entry)) = state.active_entry_mut() {
            entry.buffer.insert_text("(\"smile");
        }
        after_buffer_mutated(&mut state, &mut project, true, false);
        assert!(
            !state.completion.open,
            "typing inside a string literal should not auto-trigger code completion"
        );

        // Closing the string + paren should also keep completion closed.
        if let Some((_, entry)) = state.active_entry_mut() {
            entry.buffer.insert_text("\")\n}");
        }
        after_buffer_mutated(&mut state, &mut project, false, false);
        assert!(!state.completion.open);
        format_active_code_buffer(&mut state, &mut project);

        let (_, entry) = state.active_entry().unwrap();
        assert!(entry.diagnostics.is_empty());
        assert!(entry.buffer.text().contains("    char(\"hero\").pose(\"smile\")"));
        assert!(entry.highlights.iter().any(|t| t.kind == HighlightKind::Keyword));
        assert!(entry.highlights.iter().any(|t| t.kind == HighlightKind::Method));
        assert!(entry.highlights.iter().any(|t| t.kind == HighlightKind::String));
    }

    #[test]
    fn large_script_typing_fast_path_defers_full_parse_and_flushes_cleanly() {
        let mut project = EditorProject::load_embedded_demo();
        let entry_path = project.documents.keys().next().cloned().unwrap();

        let mut large_src = String::with_capacity(280_000);
        for i in 0..5_000 {
            large_src.push_str(&format!(
                "char(\"hero\").pose(\"smile\").at(0.5, 1.0)\n\"Hero\": \"Line {i} text.\"\n"
            ));
        }
        project.documents.get_mut(&entry_path).unwrap().source = large_src.clone();
        project.documents.get_mut(&entry_path).unwrap().dirty = false;

        let mut state = ScriptEditorState::default();
        state.service.set_host_symbols(build_host_completion_symbols());
        state.host_symbols_loaded = true;
        state.open_file(&project, &entry_path, Some(2500));
        state.tabs_dirty = false;
        state.tree_dirty = false;

        let initial_project_rev = project.revision;
        let line_off = state.active_entry().unwrap().1.buffer.line_range(2499).end;
        state
            .active_entry_mut()
            .unwrap()
            .1
            .buffer
            .set_cursor(line_off, false);

        // Simulate 60 rapid single-character keystrokes inside a 10,000-line script.
        // Keystroke 1 flips clean->dirty; keystrokes 2..60 must NOT mark tabs/tree dirty
        // and must NOT synchronously re-parse the full AST or bump `project.revision`.
        let burst = "// fast typing on a huge script without any input lag at all";
        for (i, ch) in burst.chars().enumerate() {
            if i == 1 {
                assert!(state.tabs_dirty && state.tree_dirty);
                state.tabs_dirty = false;
                state.tree_dirty = false;
            }
            let mut tmp = [0u8; 4];
            if i == 0 {
                state.active_entry_mut().unwrap().1.buffer.insert_text("\n");
            }
            state
                .active_entry_mut()
                .unwrap()
                .1
                .buffer
                .insert_text(ch.encode_utf8(&mut tmp));
            after_buffer_mutated(&mut state, &mut project, true, false);
        }

        assert!(
            !state.tabs_dirty && !state.tree_dirty,
            "subsequent keystrokes must not rebuild tabs or file tree"
        );
        assert_eq!(
            project.revision, initial_project_rev,
            "keystrokes must not synchronously bump project.revision on every character"
        );
        let (_, entry) = state.active_entry().unwrap();
        assert!(!entry.lsp_synced, "large script defers full AST parse while typing");
        assert!(!entry.project_synced, "edits wait for debounce or flush");
        assert!(state.has_dirty_hson_buffers(), "toolbar dirty indicator still active");

        // Flush LSP + project sync (runs after 160ms/280ms pause or on Save/Play/Tab switch).
        state.ensure_active_lsp_synced();
        assert!(state.flush_pending_edits(&mut project));

        let (_, entry) = state.active_entry().unwrap();
        assert!(entry.lsp_synced);
        assert!(entry.project_synced);
        assert!(entry.diagnostics.is_empty());
        assert_eq!(project.documents[&entry_path].source, entry.buffer.text());
    }

    #[test]
    fn auto_import_and_destructuring_completion_work_end_to_end_with_single_atomic_undo() {
        let mut project = EditorProject::load_embedded_demo();
        let entry_path = project.documents.keys().next().cloned().unwrap();
        let state_path = "scripts/shared_state.hks".to_string();

        let mut state = ScriptEditorState::default();
        state.service.set_host_symbols(build_host_completion_symbols());
        state.host_symbols_loaded = true;
        state.service.set_project_module_source(
            &state_path,
            canonical_module_name(&state_path).as_deref(),
            "global let hero = char(\"hero\")\nglobal var flag = false\n",
        );

        state.open_file(&project, &entry_path, None);

        // 1. Auto-import `hero` into a file with no imports yet.
        let initial = "// Header\nher";
        if let Some((_, entry)) = state.active_entry_mut() {
            entry.buffer.replace_all_text(initial, false);
            entry.buffer.set_cursor(initial.len(), false);
        }
        after_buffer_mutated(&mut state, &mut project, true, false);
        assert!(state.completion.open);
        let hero_idx = state
            .completion
            .items
            .iter()
            .position(|i| i.label == "hero" && !i.additional_edits.is_empty())
            .expect("hero auto-import candidate present");
        state.completion.selected = hero_idx;
        assert!(accept_selected_completion(&mut state, &mut project));

        let expected_after_first = "// Header\nlet .{ hero } = @shared_state\nhero";
        let (_, entry) = state.active_entry().unwrap();
        assert_eq!(entry.buffer.text(), expected_after_first);
        assert_eq!(entry.buffer.cursor, expected_after_first.len());

        // Single undo reverts BOTH `hero` and `let .{ hero } = @shared_state\n` atomically!
        assert!(state.active_entry_mut().unwrap().1.buffer.undo());
        assert_eq!(state.active_entry().unwrap().1.buffer.text(), initial);
        assert!(state.active_entry_mut().unwrap().1.buffer.redo());
        assert_eq!(state.active_entry().unwrap().1.buffer.text(), expected_after_first);

        // 2. Auto-import `flag` from the same module merges into existing `let .{ hero, flag } = @shared_state`!
        if let Some((_, entry)) = state.active_entry_mut() {
            entry.buffer.insert_text("\nfla");
        }
        after_buffer_mutated(&mut state, &mut project, true, false);
        let flag_idx = state
            .completion
            .items
            .iter()
            .position(|i| i.label == "flag" && !i.additional_edits.is_empty())
            .expect("flag merge auto-import candidate present");
        state.completion.selected = flag_idx;
        assert!(accept_selected_completion(&mut state, &mut project));
        assert_eq!(
            state.active_entry().unwrap().1.buffer.text(),
            "// Header\nlet .{ hero, flag } = @shared_state\nhero\nflag"
        );
    }
