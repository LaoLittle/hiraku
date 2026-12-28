use super::super::completion::{accept_selected_completion, refresh_lsp_completions};
use super::super::components::{
    CodeEditorReadOnlyBanner, CodeEditorReadOnlyBannerIcon, CodeEditorReadOnlyBannerText,
    CodeEditorReferencesBackdrop, CodeEditorReferencesScrollArea, CodeEditorSurface,
    CodeEditorTextViewport, FileContextMenuPopup,
};
use super::super::context_menu::{on_context_menu_action_selected, rebuild_file_context_menu};
use super::super::explorer::jump_to_navigation_location;
use super::super::host_symbols::build_host_completion_symbols;
use super::super::hover_status::{
    on_code_status_hints_toggle_press, rebuild_code_hover_popup, sync_code_editor_status_bar,
    update_code_editor_hover,
};
use super::super::keyboard_ime::{after_buffer_mutated, handle_code_editor_keyboard_and_ime};
use super::super::lsp::canonical_module_name;
use super::super::minimap::sync_code_editor_minimap;
use super::super::overlays::update_code_editor_overlays;
use super::super::pointer_input::{
    handle_code_editor_mouse_drag_and_scroll, on_code_hscroll_press, on_code_minimap_frame_press,
    on_code_minimap_surface_press, on_code_surface_press, on_code_vscroll_press,
};
use super::super::references::{
    handle_references_popup_input, on_reference_row_press, on_references_dialog_close_requested,
    rebuild_code_references_popup, split_preview_match, sync_references_dialog_shell,
};
use super::super::state::{FileContextMenuState, ScriptContextMenuState, ScriptEditorState};
use super::super::tabs::{format_active_code_buffer, sync_code_editor_readonly_banner};
use super::super::text_layout::calibrate_code_cell_width;
use super::super::viewport::rebuild_code_editor_viewport;
use crate::layout::WorkbenchWorkspaceTab;
use crate::model::EditorProject;
use crate::ui::start_screen::AppViewMode;
use crate::ui::widgets::{
    EditorWidgetsPlugin, OverlayStack, on_scroll_container_pointer_scroll,
};
use bevy::camera::NormalizedRenderTarget;
use bevy::clipboard::Clipboard;
use bevy::input::ButtonState;
use bevy::input::keyboard::{Key, KeyboardInput};
use bevy::input::mouse::{MouseScrollPixelsPerLine, MouseScrollUnit};
use bevy::input::touch::TouchPhase;
use bevy::input_focus::InputFocus;
use bevy::picking::backend::HitData;
use bevy::picking::events::{Pointer, PointerScroll};
use bevy::picking::pointer::{Location, PointerId};
use bevy::prelude::{
    App, BackgroundColor, BorderColor, ButtonInput, Color, ComputedNode, Display, Entity,
    IntoScheduleConfigs, IntoSystem, KeyCode, Messages, Mut, Node, Schedule, ScrollPosition,
    System, Text, TextColor, UiGlobalTransform, Update, Vec2, Window, World, default,
};
use bevy::window::{Ime, PrimaryWindow, RequestRedraw};
use hiraku_lsp::{DocumentHighlightKind, DocumentKind, LanguageService, Severity};

    #[test]
    fn active_document_highlights_tracks_modules_and_functions_with_cache() {
        let mut project = EditorProject::load_embedded_demo();
        let entry_path = project.documents.keys().next().cloned().unwrap();
        let src = "let ch = @story.ch1\nfn fadeIn() {}\nfadeIn()\nch.start()\nstory.goto(@story.ch1)\n";
        project.documents.get_mut(&entry_path).unwrap().source = src.to_string();

        let mut state = ScriptEditorState::default();
        state.service.set_host_symbols(build_host_completion_symbols());
        state.host_symbols_loaded = true;
        state.open_file(&project, &entry_path, None);

        // Cursor on `@story.ch1` highlights both module path references.
        let mod_off = src.find("@story.ch1").unwrap() + 2;
        state
            .active_entry_mut()
            .unwrap()
            .1
            .buffer
            .set_cursor(mod_off, false);
        let mod_hls = state.active_document_highlights().to_vec();
        assert_eq!(mod_hls.len(), 2);
        assert!(mod_hls.iter().all(|h| h.kind == DocumentHighlightKind::Module));

        // Cursor on module alias `ch` highlights alias binding and usage as Module.
        let alias_off = src.find("ch.start").unwrap() + 1;
        state
            .active_entry_mut()
            .unwrap()
            .1
            .buffer
            .set_cursor(alias_off, false);
        let alias_hls = state.active_document_highlights().to_vec();
        assert_eq!(alias_hls.len(), 2);
        assert!(alias_hls.iter().all(|h| h.kind == DocumentHighlightKind::Module));

        // Cursor on `fadeIn` highlights both declaration (Write) and call (Function).
        let fn_off = src.find("fadeIn()").unwrap() + 2;
        state
            .active_entry_mut()
            .unwrap()
            .1
            .buffer
            .set_cursor(fn_off, false);
        let fn_hls = state.active_document_highlights().to_vec();
        assert_eq!(fn_hls.len(), 2);
        assert!(fn_hls.iter().any(|h| h.kind == DocumentHighlightKind::Write));
        assert!(fn_hls.iter().any(|h| h.kind == DocumentHighlightKind::Function));

        // Multi-line selection clears occurrence highlights cleanly.
        state
            .active_entry_mut()
            .unwrap()
            .1
            .buffer
            .set_selection_range(0, src.len());
        assert!(state.active_document_highlights().is_empty());
    }

    #[test]
    fn host_catalog_hover_automatically_extracts_docs_from_hks_stdlibs() {
        let mut svc = LanguageService::new();
        svc.set_host_symbols(build_host_completion_symbols());

        let src = "\
char(\"hero\").pose(\"smile\").at(.center)
say(\"Hero\", \"Hello!\")
let v = profile.read<Int>(\"cleared\")
let ui = screen {}
panic(\"fatal\")
";
        svc.update_for_editor("scripts/test.hks", DocumentKind::Hks, Some("scripts.test"), src);

        let check = |svc: &mut LanguageService, needle: &str, sig_part: &str, doc_part: &str| {
            let off = src.find(needle).unwrap() + 1;
            let info = svc
                .hover("scripts/test.hks", off)
                .unwrap_or_else(|| panic!("expected hover for `{needle}`"));
            assert!(
                info.signature.contains(sig_part),
                "signature `{}` did not contain `{sig_part}`",
                info.signature
            );
            assert!(
                info.documentation
                    .as_deref()
                    .is_some_and(|d| d.contains(doc_part)),
                "doc `{:?}` did not contain `{doc_part}`",
                info.documentation
            );
        };

        check(&mut svc, "char", "fn char(name: String) -> Actor", "Actor");
        check(&mut svc, "pose", "fn pose(self, value: String)", "pose or expression");
        check(&mut svc, "say", "fn say(speaker: TextTemplate", "dialogue");
        check(&mut svc, "read", "fn read<T: Deserialize>", "profile storage");
        check(&mut svc, "screen", "fn screen(content: () -> Unit)", "UI root");
        check(&mut svc, "panic", "fn panic(message: String)", "Aborts script execution");
    }

    #[test]
    fn context_menu_navigation_and_jump_work_across_project_scripts() {
        let mut project = EditorProject::load_embedded_demo();
        let entry_path = project.documents.keys().next().cloned().unwrap();
        let helper_path = "scripts/nav_helpers.hks".to_string();
        let helper_src = "global fn showBanner(title: String) {\n    say(\"Sys\", title)\n}\n";
        let main_src = "let .{ showBanner } = @nav_helpers\nshowBanner(\"Hello\")\n@nav_helpers.showBanner(\"World\")\n";
        project.documents.get_mut(&entry_path).unwrap().source = main_src.to_string();
        let mut helper_doc = project.documents[&entry_path].clone();
        helper_doc.path = helper_path.clone();
        helper_doc.source = helper_src.to_string();
        project.documents.insert(helper_path.clone(), helper_doc);

        let mut state = ScriptEditorState::default();
        state.service.set_host_symbols(build_host_completion_symbols());
        state.host_symbols_loaded = true;
        for (p, d) in &project.documents {
            state.service.set_project_module_source(
                p,
                canonical_module_name(p).as_deref(),
                &d.source,
            );
        }
        state.open_file(&project, &entry_path, None);

        // 1. Go to Definition from `showBanner("Hello")` jumps into `scripts/nav_helpers.hks:1`.
        let call_off = main_src.find("showBanner(\"Hello\")").unwrap() + 2;
        let def = state
            .service
            .goto_definition(&entry_path, call_off)
            .expect("cross-file definition for showBanner");
        assert_eq!(def.path, helper_path);
        assert_eq!(def.line, 1);

        jump_to_navigation_location(&mut state, &mut project, &def);
        assert_eq!(state.active_file.as_deref(), Some(helper_path.as_str()));
        let (_, helper_buf) = state.active_entry().unwrap();
        assert_eq!(helper_buf.buffer.cursor, def.span.start);

        // 2. Find References from `global fn showBanner` in `nav_helpers.hks` finds all 3 sites in `entry_path`.
        let refs = state.service.find_references(&helper_path, def.span.start + 1);
        assert_eq!(refs.len(), 3, "expected 3 references, got {refs:?}");
        assert!(refs.iter().all(|r| r.path == entry_path));

        // 3. Jumping to a reference switches back to `entry_path` at the exact byte offset.
        jump_to_navigation_location(&mut state, &mut project, &refs[1]);
        assert_eq!(state.active_file.as_deref(), Some(entry_path.as_str()));
        let (_, main_buf) = state.active_entry().unwrap();
        assert_eq!(main_buf.buffer.cursor, refs[1].span.start);
    }

    #[test]
    fn builtin_goto_definition_opens_readonly_preview_and_blocks_all_mutations() {
        let mut project = EditorProject::load_embedded_demo();
        let entry_path = project.documents.keys().next().cloned().unwrap();
        let src = concat!(
            "let hero = char(\"hero\")\n",
            "hero.pose(\"smile\")\n",
            "say(\"Hero\", \"Hello\")\n",
            "let seen = profile.read<Int>(\"seen\")\n",
            "let root = screen {}\n",
            "scene.hideCharacters()\n",
            "story.goto(@entry)\n",
            "bg(\"forest\")\n",
            "bgm(\"theme\")\n",
            "sfx(\"click\")\n",
            "voice(\"v01\")\n",
            "delay(1s)\n",
            "choice(\"Pick\") { option(\"A\") {} }\n",
            "par { seq {} }\n",
            "panic(\"halt\")\n",
        );
        project.documents.get_mut(&entry_path).unwrap().source = src.to_string();

        let mut state = ScriptEditorState::default();
        state.load_host_catalog();
        state.open_file(&project, &entry_path, None);

        // Every built-in virtual file exposed by the editor host catalog must parse with 0 errors.
        let uris: Vec<String> = state.service.builtin_uris().to_vec();
        assert!(uris.iter().any(|u| u == "builtin://dialogue.hks"));
        assert!(uris.iter().any(|u| u == "builtin://ui.hks"));
        assert!(uris.iter().any(|u| u == "builtin://profile.hks"));
        assert!(uris.iter().any(|u| u == "builtin://scene.hks"));
        assert!(uris.iter().any(|u| u == "builtin://audio.hks"));
        assert!(uris.iter().any(|u| u == "builtin://story.hks"));
        for uri in &uris {
            let text = state.service.builtin_source(uri).expect("builtin source");
            let diags = hiraku_lsp::analysis::analyze(text, None).diagnostics;
            let errors: Vec<_> = diags
                .iter()
                .filter(|d| d.severity == Severity::Error)
                .collect();
            assert!(
                errors.is_empty(),
                "builtin `{uri}` should have 0 parse errors, got {errors:?}\n{text}"
            );
        }

        let assert_builtin_def = |state: &ScriptEditorState, needle: &str, token: &str, expected_uri: &str| {
            let off = src.find(needle).unwrap() + needle.find(token).unwrap() + 1;
            let loc = state
                .service
                .goto_definition(&entry_path, off)
                .unwrap_or_else(|| panic!("expected builtin definition for `{token}` in `{needle}`"));
            assert_eq!(loc.path, expected_uri, "unexpected URI for `{token}`");
            loc
        };

        let dialogue_def = assert_builtin_def(&state, "hero.pose(\"smile\")", "pose", "builtin://dialogue.hks");
        assert_builtin_def(&state, "say(\"Hero\"", "say", "builtin://dialogue.hks");
        assert_builtin_def(&state, "profile.read<Int>", "read", "builtin://profile.hks");
        assert_builtin_def(&state, "screen {}", "screen", "builtin://ui.hks");
        let scene_def = assert_builtin_def(&state, "scene.hideCharacters()", "hideCharacters", "builtin://scene.hks");
        assert_builtin_def(&state, "story.goto(@entry)", "goto", "builtin://story.hks");
        assert_builtin_def(&state, "bg(\"forest\")", "bg", "builtin://scene.hks");
        assert_builtin_def(&state, "bgm(\"theme\")", "bgm", "builtin://audio.hks");
        assert_builtin_def(&state, "sfx(\"click\")", "sfx", "builtin://audio.hks");
        assert_builtin_def(&state, "voice(\"v01\")", "voice", "builtin://audio.hks");
        assert_builtin_def(&state, "delay(1s)", "delay", "builtin://story.hks");
        assert_builtin_def(&state, "choice(\"Pick\")", "choice", "builtin://story.hks");
        assert_builtin_def(&state, "option(\"A\")", "option", "builtin://story.hks");
        assert_builtin_def(&state, "par { seq {} }", "par", "builtin://story.hks");
        assert_builtin_def(&state, "par { seq {} }", "seq", "builtin://story.hks");
        assert_builtin_def(&state, "panic(\"halt\")", "panic", "builtin://core.hks");

        // Jump into `builtin://dialogue.hks` and verify read-only invariants.
        jump_to_navigation_location(&mut state, &mut project, &dialogue_def);
        assert_eq!(state.active_file.as_deref(), Some("builtin://dialogue.hks"));
        assert!(state.is_active_read_only());
        assert!(!project.documents.contains_key("builtin://dialogue.hks"));

        let original_text = state.active_entry().unwrap().1.buffer.text().to_string();
        assert_eq!(state.active_entry().unwrap().1.buffer.cursor, dialogue_def.span.start);

        // Attempt mutations: typing, auto-pairs, backspace, format, completion, flush/save.
        if let Some((_, entry)) = state.active_entry_mut() {
            entry.buffer.insert_text("SHOULD_NOT_INSERT");
            entry.buffer.insert_char_with_auto_pairs('(', true);
            entry.buffer.backspace();
            entry.buffer.indent_or_tab();
        }
        after_buffer_mutated(&mut state, &mut project, true, true);
        format_active_code_buffer(&mut state, &mut project);
        refresh_lsp_completions(&mut state, true);
        assert!(!state.completion.open);
        assert!(!accept_selected_completion(&mut state, &mut project));

        let (_, ro_entry) = state.active_entry().unwrap();
        assert_eq!(ro_entry.buffer.text(), original_text);
        assert!(!ro_entry.dirty);
        assert!(!state.has_dirty_hson_buffers());
        assert!(!state.flush_pending_edits(&mut project));
        assert_eq!(state.save_dirty_hson_buffers(&mut project).unwrap(), 0);

        // Read-only selection, hover, and jumping to another virtual builtin (`builtin://scene.hks`) work!
        state.active_entry_mut().unwrap().1.buffer.select_all();
        assert_eq!(
            state.active_entry().unwrap().1.buffer.selected_text(),
            Some(original_text.as_str())
        );
        let hover = state
            .service
            .hover("builtin://dialogue.hks", dialogue_def.span.start + 1);
        assert!(hover.is_some(), "hover should work inside read-only builtin tab");

        jump_to_navigation_location(&mut state, &mut project, &scene_def);
        assert_eq!(state.active_file.as_deref(), Some("builtin://scene.hks"));
        assert!(state.is_active_read_only());
        assert!(state.active_entry().unwrap().1.buffer.text().contains("hideCharacters"));
    }

    #[test]
    fn references_popup_state_navigation_preview_highlighting_and_jump_lifecycle() {
        let mut project = EditorProject::load_embedded_demo();
        let entry_path = project.documents.keys().next().cloned().unwrap();
        let helper_path = "scripts/ref_popup_helper.hks".to_string();
        let helper_src = "global fn greet(who: String) {\n    say(\"Sys\", who)\n}\n";
        let main_src = "let .{ greet } = @ref_popup_helper\ngreet(\"Alice\")\n@ref_popup_helper.greet(\"Bob\")\n";
        project.documents.get_mut(&entry_path).unwrap().source = main_src.to_string();
        let mut helper_doc = project.documents[&entry_path].clone();
        helper_doc.path = helper_path.clone();
        helper_doc.source = helper_src.to_string();
        project.documents.insert(helper_path.clone(), helper_doc);

        let mut state = ScriptEditorState::default();
        state.load_host_catalog();
        for (p, d) in &project.documents {
            state.service.set_project_module_source(
                p,
                canonical_module_name(p).as_deref(),
                &d.source,
            );
        }
        state.open_file(&project, &helper_path, None);

        let def_off = helper_src.find("greet").unwrap() + 1;
        let sym = state.service.symbol_name_at(&helper_path, def_off).unwrap();
        assert_eq!(sym, "greet");
        let refs = state.service.find_references(&helper_path, def_off);
        assert_eq!(refs.len(), 3);

        state
            .references_popup
            .open_for(sym.clone(), helper_path.clone(), refs.clone());
        assert!(state.references_popup.open);
        assert_eq!(state.references_popup.symbol_name, "greet");
        assert_eq!(state.references_popup.selected, 0);
        assert!(state.references_popup.dirty);

        // Cycle selection forward & wrap around.
        state.references_popup.select_next();
        assert_eq!(state.references_popup.selected, 1);
        state.references_popup.select_prev();
        assert_eq!(state.references_popup.selected, 0);
        state.references_popup.select_prev();
        assert_eq!(state.references_popup.selected, 2);

        // Preview highlight splits the matched identifier cleanly.
        let chosen = state.references_popup.selected_location().unwrap().clone();
        let (before, matched, after) = split_preview_match(&chosen.preview, "greet");
        assert_eq!(matched, "greet");
        assert_eq!(format!("{before}{matched}{after}"), chosen.preview);

        // Jumping to the chosen reference closes the popup and focuses the exact target.
        jump_to_navigation_location(&mut state, &mut project, &chosen);
        assert!(!state.references_popup.open);
        assert_eq!(state.active_file.as_deref(), Some(entry_path.as_str()));
        assert_eq!(state.active_entry().unwrap().1.buffer.cursor, chosen.span.start);
    }

    #[test]
    fn references_popup_enter_does_not_leak_newline_wheel_scrolls_and_banner_survives_tab_switch() {
        let mut world = World::new();
        let mut project = EditorProject::load_embedded_demo();
        let entry_path = project.documents.keys().next().cloned().unwrap();
        let helper_path = "scripts/leak_check_helper.hks".to_string();
        let helper_src = "global fn greet(who: String) {\n    say(\"Sys\", who)\n}\n";
        let main_src = "let .{ greet } = @leak_check_helper\ngreet(\"Alice\")\n";
        project.documents.get_mut(&entry_path).unwrap().source = main_src.to_string();
        let mut helper_doc = project.documents[&entry_path].clone();
        helper_doc.path = helper_path.clone();
        helper_doc.source = helper_src.to_string();
        project.documents.insert(helper_path.clone(), helper_doc);

        let mut state = ScriptEditorState::default();
        state.load_host_catalog();
        for (p, d) in &project.documents {
            state.service.set_project_module_source(
                p,
                canonical_module_name(p).as_deref(),
                &d.source,
            );
        }
        state.open_file(&project, &helper_path, None);
        let def_off = helper_src.find("greet").unwrap() + 1;
        let refs = state.service.find_references(&helper_path, def_off);
        assert_eq!(refs.len(), 2);
        state
            .references_popup
            .open_for("greet", helper_path.clone(), refs.clone());

        let surface_ent = world.spawn(CodeEditorSurface).id();
        world.spawn((
            CodeEditorTextViewport,
            ComputedNode::default(),
            UiGlobalTransform::default(),
        ));
        let mut scroll_node = ComputedNode::default();
        scroll_node.size = Vec2::new(560.0, 200.0);
        scroll_node.content_size = Vec2::new(560.0, 800.0);
        let scroll_ent = world
            .spawn((
                CodeEditorReferencesScrollArea,
                scroll_node,
                ScrollPosition::default(),
            ))
            .id();
        let banner_ent = world
            .spawn((
                CodeEditorReadOnlyBanner,
                Node {
                    display: Display::None,
                    ..default()
                },
                BackgroundColor(Color::NONE),
                BorderColor::all(Color::NONE),
            ))
            .id();
        world.spawn((CodeEditorReadOnlyBannerIcon, TextColor(Color::NONE)));
        world.spawn((
            CodeEditorReadOnlyBannerText,
            Text::new(""),
            TextColor(Color::NONE),
        ));
        world.spawn((Window::default(), PrimaryWindow));

        world.insert_resource(AppViewMode::Workbench);
        world.insert_resource(WorkbenchWorkspaceTab::Script);
        world.insert_resource(ButtonInput::<KeyCode>::default());
        world.insert_resource(InputFocus::default());
        world.insert_resource(Clipboard::default());
        world.insert_resource(project);
        world.insert_resource(state);
        world.init_resource::<MouseScrollPixelsPerLine>();
        world.init_resource::<Messages<KeyboardInput>>();
        world.init_resource::<Messages<Ime>>();
        world.init_resource::<Messages<RequestRedraw>>();
        world.add_observer(on_scroll_container_pointer_scroll);

        let mut schedule = Schedule::default();
        schedule.add_systems(
            (
                handle_references_popup_input,
                handle_code_editor_keyboard_and_ime,
                sync_code_editor_readonly_banner,
            )
                .chain(),
        );

        // 1. PointerScroll while References Popup is open MUST scroll `CodeEditorReferencesScrollArea`.
        world.trigger(PointerScroll {
            entity: scroll_ent,
            pointer: Pointer::new(
                PointerId::Mouse,
                Location {
                    target: NormalizedRenderTarget::None {
                        width: 1024,
                        height: 768,
                    },
                    position: Vec2::ZERO,
                },
            ),
            unit: MouseScrollUnit::Pixel,
            x: 0.0,
            y: -60.0,
            hit: HitData::new(scroll_ent, 0.0, None, None),
            phase: TouchPhase::Moved,
        });
        schedule.run(&mut world);
        let scroll_y = world.get::<ScrollPosition>(scroll_ent).unwrap().y;
        assert!(
            scroll_y > 50.0,
            "expected PointerScroll to scroll References Popup, got scroll_y={scroll_y}"
        );

        // 2. Pressing `Enter` in References Popup jumps to target WITHOUT leaking a newline into
        //    `handle_code_editor_keyboard_and_ime` on the same frame!
        world
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::Enter);
        world
            .resource_mut::<Messages<KeyboardInput>>()
            .write(KeyboardInput {
                key_code: KeyCode::Enter,
                logical_key: Key::Enter,
                state: ButtonState::Pressed,
                text: None,
                repeat: false,
                window: Entity::PLACEHOLDER,
            });
        schedule.run(&mut world);

        {
            let st = world.resource::<ScriptEditorState>();
            assert!(!st.references_popup.open);
            assert_eq!(st.active_file.as_deref(), Some(entry_path.as_str()));
            let (_, target_buf) = st.active_entry().unwrap();
            assert_eq!(
                target_buf.buffer.text(),
                main_src,
                "Enter in References Popup must NEVER delete selection or insert newline into target buffer!"
            );
            assert_eq!(target_buf.buffer.cursor, refs[0].span.start);
            assert_eq!(target_buf.buffer.selected_text(), Some("greet"));
            assert_eq!(world.resource::<InputFocus>().get(), Some(surface_ent));
        }

        // 3. Opening a read-only `builtin://` tab while off the Script tab must preserve
        //    `banner_dirty` and display the yellow banner once returning to the Script tab!
        world
            .resource_mut::<ButtonInput<KeyCode>>()
            .clear_just_pressed(KeyCode::Enter);
        *world.resource_mut::<WorkbenchWorkspaceTab>() = WorkbenchWorkspaceTab::Story;
        world.resource_scope(|world, mut st: Mut<ScriptEditorState>| {
            let proj = world.resource::<EditorProject>();
            st.open_file(proj, "builtin://dialogue.hks", Some(1));
        });
        schedule.run(&mut world);
        assert_eq!(
            world.get::<Node>(banner_ent).unwrap().display,
            Display::None
        );
        assert!(
            world.resource::<ScriptEditorState>().banner_dirty,
            "banner_dirty must not be consumed while off the Script tab"
        );

        *world.resource_mut::<WorkbenchWorkspaceTab>() = WorkbenchWorkspaceTab::Script;
        schedule.run(&mut world);
        assert_eq!(
            world.get::<Node>(banner_ent).unwrap().display,
            Display::Flex,
            "yellow read-only banner must appear immediately upon switching to Script tab"
        );
    }

    #[test]
    fn script_editor_systems_have_no_query_conflicts() {
        let mut world = World::new();
        IntoSystem::into_system(calibrate_code_cell_width).initialize(&mut world);
        IntoSystem::into_system(handle_code_editor_mouse_drag_and_scroll).initialize(&mut world);
        IntoSystem::into_system(rebuild_code_editor_viewport).initialize(&mut world);
        IntoSystem::into_system(update_code_editor_overlays).initialize(&mut world);
        IntoSystem::into_system(sync_code_editor_minimap).initialize(&mut world);
        IntoSystem::into_system(rebuild_file_context_menu).initialize(&mut world);
        IntoSystem::into_system(rebuild_code_references_popup).initialize(&mut world);
        IntoSystem::into_system(handle_references_popup_input).initialize(&mut world);
        IntoSystem::into_system(sync_code_editor_readonly_banner).initialize(&mut world);
        IntoSystem::into_system(sync_code_editor_status_bar).initialize(&mut world);
        IntoSystem::into_system(update_code_editor_hover).initialize(&mut world);
        IntoSystem::into_system(rebuild_code_hover_popup).initialize(&mut world);
        IntoSystem::into_system(on_code_status_hints_toggle_press).initialize(&mut world);
        IntoSystem::into_system(on_code_surface_press).initialize(&mut world);
        IntoSystem::into_system(on_code_vscroll_press).initialize(&mut world);
        IntoSystem::into_system(on_code_hscroll_press).initialize(&mut world);
        IntoSystem::into_system(on_code_minimap_frame_press).initialize(&mut world);
        IntoSystem::into_system(on_code_minimap_surface_press).initialize(&mut world);
        IntoSystem::into_system(on_context_menu_action_selected).initialize(&mut world);
        IntoSystem::into_system(on_references_dialog_close_requested).initialize(&mut world);
        IntoSystem::into_system(sync_references_dialog_shell).initialize(&mut world);
        IntoSystem::into_system(on_reference_row_press).initialize(&mut world);
    }

    #[test]
    fn context_menu_overlay_takes_escape_priority_over_references_dialog_shell() {
        let mut app = App::new();
        app.add_plugins(EditorWidgetsPlugin)
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<Messages<RequestRedraw>>()
            .insert_resource(WorkbenchWorkspaceTab::Script)
            .insert_resource(EditorProject::load_embedded_demo());
        let mut state = ScriptEditorState::default();
        state
            .references_popup
            .open_for("greet", "scripts/entry.hks", vec![]);
        state.context_menu = Some(ScriptContextMenuState::FileTree(FileContextMenuState {
            target_path: "scripts".into(),
            is_folder: true,
            pos_logical: Vec2::new(9000.0, 9000.0),
        }));
        state.context_menu_dirty = true;
        app.insert_resource(state);

        app.world_mut().spawn((Window::default(), PrimaryWindow));
        app.world_mut().spawn(CodeEditorSurface);
        app.world_mut().spawn(FileContextMenuPopup);
        app.world_mut()
            .spawn(CodeEditorReferencesBackdrop)
            .observe(on_references_dialog_close_requested);
        app.add_systems(
            Update,
            (
                sync_references_dialog_shell.before(crate::ui::multi_window::DialogOpenUpdateSet),
                rebuild_file_context_menu,
            ),
        );

        // Initial update spawns the clamped context menu overlay and opens the references shell.
        app.update();
        assert_eq!(app.world().resource::<OverlayStack>().entries.len(), 1);
        assert!(app.world().resource::<ScriptEditorState>().references_popup.open);

        // First Escape dismisses ONLY the topmost context menu overlay; References stays open.
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::Escape);
        app.update();
        assert!(app.world().resource::<OverlayStack>().entries.is_empty());
        assert!(app.world().resource::<ScriptEditorState>().context_menu.is_none());
        assert!(app.world().resource::<ScriptEditorState>().references_popup.open);

        // Second Escape closes the References DialogShell.
        let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
        keys.reset_all();
        keys.press(KeyCode::Escape);
        app.update();
        assert!(!app.world().resource::<ScriptEditorState>().references_popup.open);
    }

    #[test]
    fn file_explorer_folders_default_to_collapsed_until_expanded() {
        use crate::ui::script_editor::components::{
            FileExplorerTreeList, FileTreeFileRow, FileTreeFolderRow,
        };
        use crate::ui::script_editor::explorer::rebuild_file_explorer_tree;
        use bevy::prelude::{AssetApp, Font, Image, TaskPoolPlugin};

        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            bevy::asset::AssetPlugin::default(),
            bevy::scene::ScenePlugin,
        ))
        .init_asset::<Font>()
        .init_asset::<Image>()
        .init_resource::<Messages<RequestRedraw>>()
        .insert_resource(WorkbenchWorkspaceTab::Script);

        let mut project = EditorProject::load_embedded_demo();
        project.documents.insert(
            "scripts/ch01/intro.hks".into(),
            crate::model::ScriptDocument::from_source_lazy(
                "scripts/ch01/intro.hks".into(),
                "\"hi\"".into(),
                false,
            ),
        );
        let mut state = ScriptEditorState::default();
        state.project_hson_files = vec![
            "settings.hson".into(),
            "characters/hero.char.hson".into(),
        ];
        state.tree_dirty = true;
        app.insert_resource(project);
        app.insert_resource(state);
        app.world_mut().spawn(FileExplorerTreeList);
        app.add_systems(Update, rebuild_file_explorer_tree);

        // 1. Default state: root-level `settings.hson` and top-level folders (`characters`, `scripts`, `ui`)
        //    are rendered, while nested folders (`scripts/ch01`) and nested files remain collapsed.
        app.update();
        let folder_paths: Vec<String> = app
            .world_mut()
            .query::<&FileTreeFolderRow>()
            .iter(app.world())
            .map(|r| r.folder_path.clone())
            .collect();
        let file_paths: Vec<String> = app
            .world_mut()
            .query::<&FileTreeFileRow>()
            .iter(app.world())
            .map(|r| r.file_path.clone())
            .collect();
        assert!(folder_paths.contains(&"scripts".to_string()));
        assert!(folder_paths.contains(&"characters".to_string()));
        assert!(!folder_paths.contains(&"scripts/ch01".to_string()));
        assert_eq!(
            file_paths,
            vec!["settings.hson".to_string(), "startup.hks".to_string()]
        );

        // 2. Expanding ONLY `scripts` reveals `scripts/ch01` (still collapsed) and top-level `scripts/*.hks`,
        //    keeping `scripts/ch01/intro.hks` and `characters/hero.char.hson` collapsed.
        {
            let mut st = app.world_mut().resource_mut::<ScriptEditorState>();
            st.expanded_folders.insert("scripts".into());
            st.tree_dirty = true;
        }
        app.update();
        let folder_paths_after: Vec<String> = app
            .world_mut()
            .query::<&FileTreeFolderRow>()
            .iter(app.world())
            .map(|r| r.folder_path.clone())
            .collect();
        let file_paths_after: Vec<String> = app
            .world_mut()
            .query::<&FileTreeFileRow>()
            .iter(app.world())
            .map(|r| r.file_path.clone())
            .collect();
        assert!(folder_paths_after.contains(&"scripts/ch01".to_string()));
        assert!(!file_paths_after.contains(&"scripts/ch01/intro.hks".to_string()));
        assert!(!file_paths_after.contains(&"characters/hero.char.hson".to_string()));
    }
