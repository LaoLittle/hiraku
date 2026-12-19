use super::actions::{
    ON_CHANGE_PRESETS, build_ui_catalog_invoke, build_ui_invoke_action, on_ui_field_changed,
    parse_ui_action,
};
use super::components::{
    UiFieldInput, UiFieldKind, UiInspectorScrollArea, UiLeftScrollArea, UiScreensListScrollArea,
};
use super::rebuild::{rebuild_ui_editor_views, seed_ui_editor_inputs};
use super::scene::ui_editor_workspace_scene;
use super::state::UiEditorState;
use crate::model::EditorProject;
use crate::model::authoring::AuthoringIndex;
use crate::model::command_list::semantic::{
    AssignmentCommand, LiteralValue, Operation, ProfileCommand, SaveSlotCommand, TypeSelection,
    UiCommand, ValueExpr,
};
use crate::model::ui_document::{UiCallbackAction, parse_ui_document, render_ui_callback_action};
use crate::ui::widgets::{
    BoundaryPolicy, EditorWidgetsPlugin, FieldSync, ScrollAxis, ScrollContainer, ScrollExtent,
};
use bevy::camera::NormalizedRenderTarget;
use bevy::ecs::system::RunSystemOnce;
use bevy::input::mouse::MouseScrollUnit;
use bevy::input::touch::TouchPhase;
use bevy::input_focus::{FocusCause, InputFocus};
use bevy::picking::backend::HitData;
use bevy::picking::events::{Pointer, PointerScroll};
use bevy::picking::pointer::{Location, PointerId};
use bevy::prelude::*;
use bevy::text::{EditableText, FontCx, LayoutCx, apply_text_edits};
use bevy::ui_widgets::ScrollArea;

#[test]
fn on_change_presets_pass_engine_ui_type_validation() {
    let tmp = std::env::temp_dir().join(format!(
        "hiraku_ui_onchange_presets_test_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    let ws = crate::model::workspace::scaffold_new_project(&tmp, "PresetTest", (1280, 720))
        .expect("scaffold project");
    let assets = ws.join("project");

    let mut widgets = String::new();
    for (_label, handler) in ON_CHANGE_PRESETS {
        if handler.contains("v: Bool") {
            widgets.push_str(&format!(
                "        checkbox(false).size(.abs(36, 36)).onChange {handler}\n"
            ));
        } else if handler.contains("v: String") {
            widgets.push_str(&format!(
                "        textInput(\"\").size(.abs(240, 40)).onChange {handler}\n"
            ));
        } else {
            widgets.push_str(&format!(
                "        slider(0.5, 0.0, 1.0).size(.abs(240, 32)).onChange {handler}\n"
            ));
        }
    }
    let settings_hks = format!(
        "global fn view(close: Fn() -> Unit) -> UiNode {{\n    canvas {{\n{widgets}    }}.onBack {{ close() }}\n}}\n"
    );
    std::fs::create_dir_all(assets.join("ui")).unwrap();
    std::fs::write(assets.join("ui/settings.hks"), settings_hks).unwrap();
    std::fs::write(
        assets.join("startup.hks"),
        "ui.open(.settings)\n\"Narrator\": \"ok\"\n",
    )
    .unwrap();

    hiraku_engine::validate_configured_story_project(&assets, "settings.hson", "startup.hks")
        .expect("all ON_CHANGE_PRESETS must pass engine validation");

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn on_click_presets_and_custom_extra_gallery_pass_engine_validation() {
    let idx = AuthoringIndex::default();

    let close_act = parse_ui_action("close(\"extra\")", "ui/title.hks", &idx);
    assert_eq!(
        close_act,
        UiCallbackAction::CloseModal {
            result: Some(ValueExpr::string("extra")),
        }
    );
    assert_eq!(render_ui_callback_action(&close_act), "close(\"extra\")");

    let bgm_act = parse_ui_action("audio.playBgm(\"bgm/theme\"); ()", "ui/extra.hks", &idx);
    assert!(matches!(
        &bgm_act,
        UiCallbackAction::Invoke {
            operation: Operation::Catalog(cat),
            coerce_unit: true,
            ..
        } if cat.callee == "audio.playBgm"
    ));
    assert_eq!(
        render_ui_callback_action(&bgm_act),
        "audio.playBgm(\"bgm/theme\"); ()"
    );

    let stop_act = parse_ui_action("audio.stopBgm(); ()", "ui/extra.hks", &idx);
    assert!(matches!(
        &stop_act,
        UiCallbackAction::Invoke {
            operation: Operation::Catalog(cat),
            coerce_unit: true,
            ..
        } if cat.callee == "audio.stopBgm"
    ));
    assert_eq!(render_ui_callback_action(&stop_act), "audio.stopBgm(); ()");

    let state_act = parse_ui_action("viewing = \"cg/end_1\"", "ui/extra.hks", &idx);
    assert_eq!(
        state_act,
        UiCallbackAction::Assign(AssignmentCommand {
            target: "viewing".into(),
            value: ValueExpr::string("cg/end_1"),
            spans: None,
        })
    );
    assert_eq!(
        render_ui_callback_action(&state_act),
        "viewing = \"cg/end_1\""
    );

    let tmp = std::env::temp_dir().join(format!(
        "hiraku_ui_extra_gallery_test_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    let ws = crate::model::workspace::scaffold_new_project(&tmp, "ExtraGallery", (1280, 720))
        .expect("scaffold project");
    let assets = ws.join("project");
    std::fs::create_dir_all(assets.join("ui")).unwrap();

    let extra_hks = r#"global var viewing: String = ""

global fn view(close: Fn() -> Unit) -> UiNode {
    canvas {
        column {
            button { text("CG 1") }.size(.abs(200, 60)).visible(profile.read<Bool>("cg_01") ?: false).enabled(profile.read<Bool>("cg_01") ?: false).onClick { viewing = "bg/default" }
            button { text("Close CG") }.size(.abs(200, 60)).visible(viewing != "").onClick { viewing = "" }
            button { text("Play BGM") }.size(.abs(200, 60)).onClick { audio.playBgm("theme"); () }
            button { text("Stop BGM") }.size(.abs(200, 60)).onClick { audio.stopBgm(); () }
            button { text("Save") }.size(.abs(200, 60)).onClick { storage.save("slot_1") }
            button { text("Load") }.size(.abs(200, 60)).onClick { storage.load("slot_1") }
            button { text("Delete") }.size(.abs(200, 60)).onClick { storage.delete("slot_1") }
            button { text("Ask Exit") }.size(.abs(200, 60)).onClick { profile.write("prefs/ask_exit", false) }
            button { text("Auto") }.size(.abs(200, 60)).onClick { preferences.setAutoDialogue(!dialogue.autoEnabled); () }
            button { text("Skip") }.size(.abs(200, 60)).onClick { preferences.setFastForward(!dialogue.fastForwardEnabled); () }
            button { text("Hide") }.size(.abs(200, 60)).onClick { story.hideInterface(); () }
            button { text("Voice") }.size(.abs(200, 60)).onClick { audio.playVoice(dialogue.voice); () }
            button { text("Exit") }.size(.abs(200, 60)).onClick { exit() }
            button { text("Back") }.size(.abs(200, 60)).onClick { close() }
        }
    }.onBack { close() }
}
"#;
    let title_hks = r#"global fn view(close: Fn(String) -> Unit) -> UiNode {
    canvas {
        column {
            text("CLEARED").visible(profile.read<Bool>("end_true") ?: false)
            button { text("Start") }.size(.abs(200, 60)).onClick { close("newGame") }
            button { text("Extra Direct") }.size(.abs(200, 60)).onClick { ui.open(@root.ui.extra.view) }
            button { text("Extra Via Close") }.size(.abs(200, 60)).onClick { close("extra") }
        }
    }
}
"#;
    std::fs::write(assets.join("ui/extra.hks"), extra_hks).unwrap();
    std::fs::write(assets.join("ui/title.hks"), title_hks).unwrap();
    std::fs::write(
        assets.join("startup.hks"),
        "let action = ui.open(@root.ui.title.view)\nif action == \"extra\" {\n    ui.open(@root.ui.extra.view)\n}\n\"Narrator\": \"ok\"\n",
    )
    .unwrap();

    hiraku_engine::validate_configured_story_project(&assets, "settings.hson", "startup.hks")
        .expect("custom Extra gallery + Title wiring + semantic onClick actions must pass engine validation");

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn semantic_ui_domain_actions_roundtrip_ast_and_project_functions_without_string_splits() {
    let mut index = AuthoringIndex::default();
    index.upsert_document(
        "scripts/ch01.hks",
        "profile.write(\"gallery/cg_01\", true)\nstorage.save(\"continue\")\n",
        1,
    );
    index.upsert_document(
        "ui/settings.hks",
        "global var activeTab: Int = 0\n\
         fn selectTab(tab: Int, notify: Bool) -> Unit {\n    activeTab = tab\n}\n\
         global fn view(close: Fn() -> Unit) -> UiNode {\n    canvas {}\n}\n",
        1,
    );

    assert!(index.profile_keys.contains_key("gallery/cg_01"));
    assert!(index.save_slots.contains_key("continue"));

    // 1. profile.write (inferred and explicit <T>)
    let prof_inferred = build_ui_invoke_action(
        Operation::Profile(ProfileCommand::Write {
            key: ValueExpr::string("prefs/ask_exit"),
            value: ValueExpr::Literal(LiteralValue::Bool(false)),
            ty: TypeSelection::Inferred,
        }),
        false,
    );
    let prof_src = render_ui_callback_action(&prof_inferred);
    assert_eq!(prof_src, "profile.write(\"prefs/ask_exit\", false)");
    assert_eq!(
        parse_ui_action(&prof_src, "ui/settings.hks", &index),
        prof_inferred
    );

    let prof_explicit = parse_ui_action(
        "profile.write<Int>(\"gallery/page\", 2)",
        "ui/settings.hks",
        &index,
    );
    assert_eq!(
        render_ui_callback_action(&prof_explicit),
        "profile.write<Int>(\"gallery/page\", 2)"
    );

    // 2. storage.save / load / delete / saveTitled (with commas & `=` inside title string!)
    for raw in [
        "storage.save(\"slot_1\")",
        "storage.load(\"continue\")",
        "storage.delete(\"quick\")",
        "storage.saveTitled(\"slot_1\", \"Chapter 1, Part 2 = Dawn\")",
    ] {
        let parsed = parse_ui_action(raw, "ui/save.hks", &index);
        assert!(
            matches!(
                &parsed,
                UiCallbackAction::Invoke {
                    operation: Operation::SaveSlot(
                        SaveSlotCommand::Save { .. }
                            | SaveSlotCommand::Load { .. }
                            | SaveSlotCommand::Delete { .. }
                            | SaveSlotCommand::SaveTitled { .. }
                    ),
                    execution,
                    ..
                } if execution.is_ui_effect()
            ),
            "expected ScriptDomain::Ui UiEffect storage command for `{raw}`, got {parsed:?}"
        );
        assert_eq!(render_ui_callback_action(&parsed), raw);
    }

    // 3. ui.open (both @ui module selector and built-in .role) & close()
    for raw in [
        "ui.open(@ui.settings.view)",
        "ui.open(.settings)",
        "ui.open(@ui.confirm.view, .{ prompt: \"Exit?\" })",
        "close()",
        "close(true)",
    ] {
        let parsed = parse_ui_action(raw, "ui/menu.hks", &index);
        assert!(matches!(
            parsed,
            UiCallbackAction::Invoke {
                operation: Operation::Ui(UiCommand::Open { .. }),
                ..
            } | UiCallbackAction::CloseModal { .. }
        ));
        assert_eq!(render_ui_callback_action(&parsed), raw);
    }

    // 4. Play SFX (`sfx("ui/click")`) and UI state assignment (`activeTab = 2`)
    let sfx_act = build_ui_catalog_invoke("sfx", vec![ValueExpr::string("ui/click")], false);
    let sfx_hks = render_ui_callback_action(&sfx_act);
    assert_eq!(sfx_hks, "sfx(\"ui/click\")");
    assert_eq!(parse_ui_action(&sfx_hks, "ui/settings.hks", &index), sfx_act);

    let assign = parse_ui_action("activeTab = 2", "ui/settings.hks", &index);
    assert!(matches!(assign, UiCallbackAction::Assign(_)));
    assert_eq!(render_ui_callback_action(&assign), "activeTab = 2");

    // 5. User-defined Project Function resolved via AuthoringIndex
    let pfn = parse_ui_action("selectTab(3, true)", "ui/settings.hks", &index);
    let UiCallbackAction::Invoke {
        operation: Operation::ProjectFn(call),
        ..
    } = &pfn
    else {
        panic!("expected Operation::ProjectFn, got {pfn:?}");
    };
    assert_eq!(call.callee, "selectTab");
    assert_eq!(call.definition_path, "ui/settings.hks");
    assert_eq!(call.params.len(), 2);
    assert_eq!(render_ui_callback_action(&pfn), "selectTab(3, true)");
}

#[test]
fn scroll_container_handles_ui_editor_side_panes_and_nested_screen_list_without_aliasing() {
    let mut app = App::new();
    app.add_plugins(EditorWidgetsPlugin)
        .init_resource::<ButtonInput<KeyCode>>();
    app.world_mut().register_component::<Window>();

    let left = app
        .world_mut()
        .spawn((
            UiLeftScrollArea,
            ScrollContainer {
                axis: ScrollAxis::Vertical,
                boundary: BoundaryPolicy::Contain,
                extent: ScrollExtent::Explicit(Vec2::new(0.0, 240.0)),
            },
        ))
        .id();
    let nested_screens = app
        .world_mut()
        .spawn((
            ChildOf(left),
            UiScreensListScrollArea,
            ScrollContainer {
                axis: ScrollAxis::Vertical,
                boundary: BoundaryPolicy::BubbleAtEdge,
                extent: ScrollExtent::Explicit(Vec2::new(0.0, 50.0)),
            },
        ))
        .id();
    let insp = app
        .world_mut()
        .spawn((
            UiInspectorScrollArea,
            ScrollContainer {
                axis: ScrollAxis::Vertical,
                boundary: BoundaryPolicy::Contain,
                extent: ScrollExtent::Explicit(Vec2::new(0.0, 360.0)),
            },
        ))
        .id();

    assert!(!app.world().entity(left).contains::<ScrollArea>());
    assert!(!app.world().entity(nested_screens).contains::<ScrollArea>());
    assert!(!app.world().entity(insp).contains::<ScrollArea>());

    let mk_scroll = |entity: Entity, y: f32| PointerScroll {
        entity,
        pointer: Pointer::new(
            PointerId::Mouse,
            Location {
                target: NormalizedRenderTarget::None {
                    width: 1280,
                    height: 720,
                },
                position: Vec2::new(1100.0, 300.0),
            },
        ),
        unit: MouseScrollUnit::Pixel,
        x: 0.0,
        y,
        hit: HitData::new(entity, 0.0, None, None),
        phase: TouchPhase::Moved,
    };

    // Scrolling inspector pane updates only inspector ScrollPosition.
    app.world_mut().trigger(mk_scroll(insp, -75.0));
    app.update();
    assert_eq!(app.world().get::<ScrollPosition>(insp).unwrap().y, 75.0);
    assert_eq!(app.world().get::<ScrollPosition>(left).unwrap().y, 0.0);

    // Scrolling nested UI screens list scrolls inner list first, then bubbles at edge to left pane.
    app.world_mut().trigger(mk_scroll(nested_screens, -50.0));
    app.update();
    assert_eq!(
        app.world().get::<ScrollPosition>(nested_screens).unwrap().y,
        50.0
    );
    assert_eq!(app.world().get::<ScrollPosition>(left).unwrap().y, 0.0);

    app.world_mut().trigger(mk_scroll(nested_screens, -30.0));
    app.update();
    assert_eq!(
        app.world().get::<ScrollPosition>(nested_screens).unwrap().y,
        50.0
    );
    assert_eq!(app.world().get::<ScrollPosition>(left).unwrap().y, 30.0);
}

#[test]
fn field_sync_seeding_and_caret_movement_emit_zero_spurious_hks_edits() {
    let mut app = App::new();
    app.add_plugins(EditorWidgetsPlugin)
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<UiEditorState>();

    let initial_hks = "global fn view(close: Fn() -> Unit) -> UiNode {\n    canvas {\n        button { text(\"Save\") }.size(.abs(200, 60)).onClick { storage.save(\"slot_1\") }\n    }\n}\n";
    let mut project = EditorProject::load_embedded_demo();
    project.documents.insert(
        "ui/save.hks".into(),
        crate::model::project::ScriptDocument::from_source(
            "ui/save.hks".into(),
            initial_hks.into(),
            false,
        ),
    );
    let rev_before = project.revision;

    let mut ui_state = UiEditorState::default();
    ui_state.active_doc = Some("ui/save.hks".into());
    ui_state.model = parse_ui_document(initial_hks, (1920, 1080));
    ui_state.selected_widget = ui_state
        .model
        .nodes
        .iter()
        .find(|n| n.on_click_raw.is_some())
        .map(|n| n.id);

    app.insert_resource(project);
    app.insert_resource(ui_state);

    let input = app
        .world_mut()
        .spawn((
            UiFieldInput(UiFieldKind::OnClickSaveSlot),
            EditableText::new("slot_1"),
            FieldSync {
                last_committed: "slot_1".into(),
                pending_seed: None,
            },
        ))
        .observe(on_ui_field_changed)
        .id();

    let flush_text_edits = |world: &mut World| {
        world.init_resource::<FontCx>();
        world.init_resource::<LayoutCx>();
        world.init_resource::<bevy::clipboard::Clipboard>();
        world.run_system_once(apply_text_edits).unwrap();
        world.flush();
    };

    // 1. Initial seed & unfocused apply_text_edits emits zero project edits.
    flush_text_edits(app.world_mut());
    assert_eq!(app.world().resource::<EditorProject>().revision, rev_before);

    // 2. Focused caret movement (text unchanged == "slot_1") emits zero project edits.
    app.world_mut()
        .resource_mut::<InputFocus>()
        .set(input, FocusCause::Navigated);
    flush_text_edits(app.world_mut());
    assert_eq!(app.world().resource::<EditorProject>().revision, rev_before);

    // 3. Real focused user edit updates `.onClick` cleanly via AST semantic renderer.
    app.world_mut()
        .get_mut::<EditableText>(input)
        .unwrap()
        .editor_mut()
        .set_text("slot_2");
    flush_text_edits(app.world_mut());

    let updated_project = app.world().resource::<EditorProject>();
    assert!(updated_project.revision > rev_before);
    assert!(
        updated_project.documents["ui/save.hks"]
            .source
            .contains("storage.save(\"slot_2\")")
    );
}

#[test]
fn ui_editor_systems_have_no_query_conflicts() {
    let mut world = World::new();
    let _ = ui_editor_workspace_scene;
    let mut sys_rebuild = IntoSystem::into_system(rebuild_ui_editor_views);
    sys_rebuild.initialize(&mut world);
    let mut sys_seed = IntoSystem::into_system(seed_ui_editor_inputs);
    sys_seed.initialize(&mut world);
}
