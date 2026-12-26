use super::actions::{
    ON_CHANGE_PRESETS, build_ui_catalog_invoke, build_ui_invoke_action, on_ui_field_changed,
    parse_ui_action,
};
use super::components::{
    UiDraftField, UiDraftInput, UiFieldInput, UiFieldKind, UiInspectorBody, UiInspectorScrollArea,
    UiLeftScrollArea, UiScreensListScrollArea,
};
use super::inspector::{reconcile_right_inspector_in_world, retry_deferred_ui_inspector_slots};
use super::modifiers::{
    UiEditorInspectorSession, ui_color_encoding_for_modifier, ui_numeric_policy_for_modifier,
    ui_numeric_range_for_modifier,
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
use crate::model::project::{MAX_DOCUMENT_UNDO_ENTRIES, ScriptDocument};
use crate::model::ui_document::{
    UiCallbackAction, encode_hks_ui_string_literal, parse_ui_document, render_ui_callback_action,
    ui_modifier_catalog, ui_modifier_spec, ui_raw_universal_schema_bundle,
    ui_universal_schema_bundle, ui_widget_is_content_builder,
};
use crate::model::universal_inspector::{InteractionToken, PathSegment};
use crate::ui::universal_inspector::{
    UniversalAddModifierRequested, UniversalAddPropertyButton, UniversalDrivenInput,
    UniversalFormState, UniversalInspectorPlugin, UniversalOverloadSelected,
    UniversalRowChromeState, UniversalStatementHeader,
};
use crate::ui::widgets::{
    BoundaryPolicy, ColorPanelChange, ColorPanelPopover, EditorWidgetsPlugin, FieldSync,
    OverlayStack, PetalsColorPanelState, PetalsColorSwatchState, ScalarDraftChanged,
    ScalarEditCancelled, ScalarInputConfig, ScalarValueChange, ScrollAxis, ScrollContainer,
    ScrollExtent, ValidationState,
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
use bevy::ui_widgets::{Activate, ScrollArea};
use hiraku_petals::{
    ColorChannelDriverBadge, FormRow, FormRowState, PetalsColorPanelLocks, PetalsScalarParts,
    QuickPickActivated, TextFieldCommitted,
};
use hiraku_schema::{
    CallableKey, CallableRole, ColorEncoding, NumericLiteral, ParameterOmission, PropertyUnit,
    ScriptDomain, SignatureKey, StructSchemaRef,
};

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
    let mut sys_retry = IntoSystem::into_system(retry_deferred_ui_inspector_slots);
    sys_retry.initialize(&mut world);
    let mut sys_seed = IntoSystem::into_system(seed_ui_editor_inputs);
    sys_seed.initialize(&mut world);
}

fn collect_descendants(world: &World, root: Entity) -> Vec<Entity> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(ent) = stack.pop() {
        out.push(ent);
        if let Some(children) = world.get::<Children>(ent) {
            stack.extend(children.iter());
        }
    }
    out
}

fn setup_ui_inspector_test_app(
    doc_path: &str,
    source: &str,
    select_pred: impl Fn(&crate::model::ui_document::UiWidgetNode) -> bool,
) -> (App, Entity) {
    let mut app = App::new();
    app.add_plugins((
        TaskPoolPlugin::default(),
        bevy::asset::AssetPlugin::default(),
        bevy::scene::ScenePlugin,
        EditorWidgetsPlugin,
        UniversalInspectorPlugin,
    ))
    .init_asset::<Font>()
    .init_resource::<ButtonInput<KeyCode>>()
    .init_resource::<UiEditorInspectorSession>();

    let mut project = EditorProject::load_embedded_demo();
    project.assets.engine_catalog.textures.push(
        hiraku_engine::authoring::ProjectAssetEntry {
            id: "ui/btn_hover".into(),
            source_path: "textures/ui/btn_hover.png".into(),
        },
    );
    project
        .assets
        .texture_id_set
        .insert("ui/btn_hover".into());
    project.documents.insert(
        doc_path.into(),
        ScriptDocument::from_source(doc_path.into(), source.into(), false),
    );

    let mut ui_state = UiEditorState::default();
    ui_state.active_doc = Some(doc_path.into());
    ui_state.model = parse_ui_document(source, (1920, 1080));
    let selected_id = ui_state
        .model
        .nodes
        .iter()
        .find(|n| select_pred(n))
        .expect("target widget in UI document")
        .id;
    ui_state.selected_widget = Some(selected_id);

    app.insert_resource(project);
    app.insert_resource(ui_state);

    let insp_body = app
        .world_mut()
        .spawn((Node::default(), UiInspectorBody))
        .id();
    reconcile_right_inspector_in_world(app.world_mut(), insp_body);
    app.update();
    (app, insp_body)
}

fn find_mounted_modifier_row(world: &World, insp_body: Entity, method: &str) -> Entity {
    let want_seg = PathSegment::Modifier(method.to_owned());
    for ent in collect_descendants(world, insp_body) {
        if let Some(fs) = world.get::<UniversalFormState>(ent) {
            for (addr, &row_ent) in &fs.rows {
                if addr.path.segments() == std::slice::from_ref(&want_seg) {
                    return row_ent;
                }
            }
        }
    }
    panic!("expected mounted PropertyRowShell for `.{method}`");
}

#[test]
fn ui_schema_domain_parity_content_builders_color_encodings_and_numeric_policies() {
    let raw_engine_ui = hiraku_engine::authoring::universal_schema_bundle(ScriptDomain::Ui);
    assert_eq!(ui_raw_universal_schema_bundle(), &raw_engine_ui);
    assert_eq!(
        ui_universal_schema_bundle(),
        &raw_engine_ui,
        "ui_universal_schema_bundle() must match universal_schema_bundle(ScriptDomain::Ui) 100% with zero editor-side policy divergence"
    );

    // 1. Every `UiNode` receiver method in `universal_schema_bundle(ScriptDomain::Ui)` must exist
    //    in `ui_modifier_catalog()` with zero phantom / ad-hoc methods.
    let engine_uinode_methods: Vec<&hiraku_schema::InvocationSchema> = raw_engine_ui
        .invocations
        .iter()
        .filter(|inv| {
            inv.callable.domain == ScriptDomain::Ui
                && inv.callable.receiver_type.as_deref() == Some("UiNode")
        })
        .collect();
    assert_eq!(
        ui_modifier_catalog().len(),
        engine_uinode_methods.len(),
        "ui_modifier_catalog() must have 1:1 parity with UiNode methods in universal_schema_bundle(ScriptDomain::Ui)"
    );
    for inv in &engine_uinode_methods {
        let method = inv.callable.public_name.as_str();
        let spec = ui_modifier_spec(method)
            .unwrap_or_else(|| panic!("missing UiModifierSpec for UiNode::{method}"));
        assert_eq!(spec.role, inv.role);
        assert_eq!(
            spec.is_zero_arg,
            inv.overloads.first().is_some_and(|ov| ov.params.is_empty())
        );
    }
    // Non-existent phantom modifier names from legacy ad-hoc tables must NOT exist.
    for phantom in ["borderColor", "borderRadius", "borderWidth", "height"] {
        assert!(ui_modifier_spec(phantom).is_none());
        assert_eq!(ui_color_encoding_for_modifier(phantom), None);
        assert!(ui_numeric_policy_for_modifier(phantom).is_none());
    }

    // 2. `CallableRole::ContentBuilder` constructors vs leaf constructors (Astra §9.2).
    for builder in [
        "screen",
        "canvas",
        "column",
        "row",
        "scrollable",
        "button",
        "toggle",
        "choiceOptions",
    ] {
        assert!(
            ui_widget_is_content_builder(builder),
            "`{builder}` must resolve CallableRole::ContentBuilder from SchemaDomain::Ui"
        );
    }
    for leaf in [
        "image",
        "text",
        "slider",
        "checkbox",
        "textInput",
        "progress",
        "spacer",
        "term",
    ] {
        assert!(
            !ui_widget_is_content_builder(leaf),
            "`{leaf}` must NOT be marked ContentBuilder"
        );
    }
    for content_mod in ["checked", "hovered", "pressed"] {
        assert_eq!(
            ui_modifier_spec(content_mod).unwrap().role,
            CallableRole::ContentBuilder
        );
    }

    // 3. `ColorEncoding::Float01` (`0.0..=1.0`) sourced directly from `SchemaDomain::Ui`.
    for color_method in ["surface", "hoveredSurface", "color", "overlay", "tint"] {
        assert_eq!(
            ui_color_encoding_for_modifier(color_method),
            Some(ColorEncoding::Float01),
            "`.{color_method}` must resolve ColorEncoding::Float01"
        );
    }
    for non_color in ["padding", "gap", "opacity", "at", "size", "visible"] {
        assert_eq!(ui_color_encoding_for_modifier(non_color), None);
    }

    // 4. Soft/hard `NumericRange` parity with `universal_schema_bundle(ScriptDomain::Ui)` +
    //    `UiPosition` / `UiSize` `px` vs `%` bounds.
    let opacity_range = ui_numeric_range_for_modifier("opacity").expect("opacity range");
    assert_eq!(opacity_range.soft_min, Some(0.0));
    assert_eq!(opacity_range.soft_max, Some(1.0));
    assert_eq!(opacity_range.hard_min, Some(0.0));
    assert_eq!(opacity_range.hard_max, Some(1.0));

    for spacing in ["gap", "padding"] {
        let r = ui_numeric_range_for_modifier(spacing).expect("spacing range");
        let engine_r = raw_engine_ui
            .invocation(&hiraku_schema::CallableKey::method(
                ScriptDomain::Ui,
                "UiNode",
                spacing,
            ))
            .unwrap()
            .overloads[0]
            .projections[0]
            .property
            .numeric
            .unwrap()
            .authoring;
        assert_eq!(r, engine_r, "`.{spacing}` range must match engine UI schema verbatim");
        assert!(
            r.soft_max.unwrap() < r.hard_max.unwrap(),
            "`.{spacing}` must distinguish soft_max ({:?}) < hard_max ({:?})",
            r.soft_max,
            r.hard_max
        );
    }

    let ui_bundle = ui_universal_schema_bundle();
    let ui_size_enum = ui_bundle
        .enums
        .values()
        .find(|e| e.public_name == "UiSize")
        .expect("UiSize enum");
    let abs_w = &ui_size_enum.variant("abs").unwrap().payload[0];
    let rel_w = &ui_size_enum.variant("rel").unwrap().payload[0];
    assert_eq!(abs_w.numeric.unwrap().authoring.unit, PropertyUnit::Pixels);
    assert_eq!(abs_w.numeric.unwrap().authoring.hard_min, Some(0.0));
    assert_eq!(rel_w.numeric.unwrap().authoring.unit, PropertyUnit::Percent);
    assert_eq!(rel_w.numeric.unwrap().authoring.hard_min, Some(0.0));
    assert_eq!(rel_w.numeric.unwrap().authoring.hard_max, Some(100.0));
}

#[test]
fn post_block_button_color_scrub_preserves_theme_alpha_byte_for_byte_and_coalesces_one_cmd_z_undo()
{
    let initial_hks = "global fn view() -> UiNode {\n    canvas {\n        button(idx) { text(lbl) }.size(.abs(720, 72)).surface(0.1, 0.2, 0.3, themeAlpha).padding(16)\n    }\n}\n";
    let (mut app, insp_body) =
        setup_ui_inspector_test_app("ui/choice.hks", initial_hks, |n| n.callee_name == "button");

    // 1. Astra §9.2: `button(idx) { text(lbl) }.size(.abs(720, 72))...` mounts inside a
    //    `StatementFrame` `BlockWrapper` (`"content{}"`) with `idx` bound as a `Driven` parameter!
    {
        let w = app.world();
        let desc = collect_descendants(w, insp_body);
        let stmt_hdr = desc
            .iter()
            .find_map(|&e| w.get::<UniversalStatementHeader>(e))
            .expect("ContentBuilder BlockWrapper StatementFrame header");
        assert_eq!(stmt_hdr.construct_tag, "content{}");

        let driven_vals: Vec<String> = desc
            .iter()
            .filter(|&&e| w.get::<UniversalDrivenInput>(e).is_some())
            .filter_map(|&e| w.get::<EditableText>(e).map(|ed| ed.value().to_string()))
            .collect();
        assert!(
            driven_vals.iter().any(|s| s == "idx"),
            "expected button(idx) call-head parameter `idx` to mount as Driven, got {driven_vals:?}"
        );
    }

    // 2. Locate `.surface(0.1, 0.2, 0.3, themeAlpha)` row: verify 2px Unity Override bar,
    //    purple `has_driven_channel` swatch dot, and locked `A: fx(themeAlpha)` pill!
    let surface_row = find_mounted_modifier_row(app.world(), insp_body, "surface");
    let swatch = {
        let w = app.world();
        assert!(w.get::<FormRowState>(surface_row).unwrap().override_indicator);
        let desc = collect_descendants(w, surface_row);
        let locks: Vec<(usize, String)> = desc
            .iter()
            .filter_map(|&e| w.get::<ColorChannelDriverBadge>(e))
            .map(|b| (b.channel, b.expression.clone()))
            .collect();
        assert_eq!(locks, vec![(3, "themeAlpha".to_string())]);

        let sw = desc
            .iter()
            .copied()
            .find(|&e| w.get::<PetalsColorSwatchState>(e).is_some())
            .expect("mounted surface PetalsColorSwatch");
        assert!(w.get::<PetalsColorSwatchState>(sw).unwrap().has_driven_channel);
        sw
    };

    // 3. Click swatch -> opens `ColorPanelPopover` with `locked_channels[3] == Some("themeAlpha")`.
    app.world_mut().trigger(Activate { entity: swatch });
    app.world_mut().flush();
    assert_eq!(app.world().resource::<OverlayStack>().entries.len(), 1);
    let popover = *app
        .world_mut()
        .query::<&ColorPanelPopover>()
        .single(app.world())
        .expect("mounted ColorPanelPopover");
    assert_eq!(
        app.world()
            .get::<PetalsColorPanelLocks>(popover.color_panel)
            .unwrap()
            .locked_channels,
        [None, None, None, Some("themeAlpha".to_string())]
    );
    assert_eq!(
        app.world()
            .get::<PetalsColorPanelState>(popover.color_panel)
            .unwrap()
            .locked_mask,
        0b1000
    );

    // 4. Multi-frame HSV wheel scrub (`changed_mask: 0b1111`!) + reconcile mid-popover:
    //    - NEVER overwrites `themeAlpha`!
    //    - NEVER tears down the open `ColorPanelPopover`!
    //    - Coalesces all live frames + release into 1 single Undo step!
    for (rgba, committed) in [
        ([0.15, 0.30, 0.45, 0.05], false),
        ([0.20, 0.40, 0.60, 0.00], false),
        ([0.25, 0.50, 0.75, 0.99], true),
    ] {
        app.world_mut().trigger(ColorPanelChange {
            entity: popover.color_panel,
            rgba,
            committed,
            changed_mask: 0b1111,
        });
        app.world_mut().flush();
        reconcile_right_inspector_in_world(app.world_mut(), insp_body);
        app.world_mut().flush();
        assert_eq!(
            app.world().resource::<OverlayStack>().entries.len(),
            1,
            "open ColorPanelPopover must NEVER be torn down by inspector reconciliation!"
        );
    }

    let expected_edited = "global fn view() -> UiNode {\n    canvas {\n        button(idx) { text(lbl) }.size(.abs(720, 72)).surface(0.25, 0.5, 0.75, themeAlpha).padding(16)\n    }\n}\n";
    let doc = &app.world().resource::<EditorProject>().documents["ui/choice.hks"];
    assert_eq!(
        doc.source, expected_edited,
        "HSV scrub must preserve `themeAlpha`, `{{ text(lbl) }}`, `.size(...)`, and `.padding(16)` byte-for-byte!"
    );
    assert_eq!(
        doc.undo_stack.len(),
        1,
        "multi-frame HSV scrub must coalesce into exactly 1 Undo entry"
    );

    // 5. 1-step `Cmd+Z` Undo restores the exact pre-scrub source byte-for-byte!
    assert!(
        app.world_mut()
            .resource_mut::<EditorProject>()
            .documents
            .get_mut("ui/choice.hks")
            .unwrap()
            .undo()
    );
    assert_eq!(
        app.world().resource::<EditorProject>().documents["ui/choice.hks"].source,
        initial_hks
    );
}

#[test]
fn modifier_revert_button_removes_padding_cleanly_and_supports_reactive_getter_fx_driver() {
    let initial_hks = "global fn view() -> UiNode {\n    canvas {\n        button(idx) { text(lbl) }.size(.abs(720, 72)).surface(0.1, 0.2, 0.3, themeAlpha).padding(16)\n    }\n}\n";
    let (mut app, insp_body) =
        setup_ui_inspector_test_app("ui/revert.hks", initial_hks, |n| n.callee_name == "button");

    // 1. Verify `.padding(16)` row has 2px Override bar + `↺` Revert button, and clicking `↺`
    //    removes `.padding(16)` cleanly via `HksSourceBackend`!
    let padding_row = find_mounted_modifier_row(app.world(), insp_body, "padding");
    let revert_btn = {
        let w = app.world();
        assert!(w.get::<FormRowState>(padding_row).unwrap().override_indicator);
        let form_row = *w.get::<FormRow>(padding_row).unwrap();
        assert_eq!(w.get::<Node>(form_row.override_bar).unwrap().display, Display::Flex);
        let chrome = w.get::<UniversalRowChromeState>(padding_row).unwrap();
        chrome.revert_button.expect("padding `↺` Revert button")
    };

    app.world_mut().trigger(Activate { entity: revert_btn });
    app.world_mut().flush();
    reconcile_right_inspector_in_world(app.world_mut(), insp_body);
    app.update();

    let after_revert = "global fn view() -> UiNode {\n    canvas {\n        button(idx) { text(lbl) }.size(.abs(720, 72)).surface(0.1, 0.2, 0.3, themeAlpha)\n    }\n}\n";
    assert_eq!(
        app.world().resource::<EditorProject>().documents["ui/revert.hks"].source,
        after_revert
    );
    assert_eq!(
        app.world().resource::<EditorProject>().documents["ui/revert.hks"]
            .undo_stack
            .len(),
        1
    );

    // 2. Request `+ Add Property` (`UniversalAddModifierRequested` via mounted `UniversalAddPropertyButton`)
    //    for `"opacity"` and verify purple `fx` Driver (`HksBindable<Float>` `{ expr }` `ReactiveGetter`
    //    <-> `Immediate` expression mode chip)!
    let add_req = {
        let w = app.world();
        let add_btn = collect_descendants(w, insp_body)
            .into_iter()
            .find_map(|e| w.get::<UniversalAddPropertyButton>(e))
            .expect("mounted UniversalAddPropertyButton");
        assert!(
            add_btn.options.iter().any(|o| o.id == "opacity"),
            "expected `+ Add Property` menu to offer `opacity` from SchemaDomain::Ui"
        );
        UniversalAddModifierRequested {
            entity: add_btn.event_target,
            target_address: add_btn.target_address.clone(),
            method_name: "opacity".into(),
            token: add_btn.token,
        }
    };
    app.world_mut().trigger(add_req);
    app.world_mut().flush();
    reconcile_right_inspector_in_world(app.world_mut(), insp_body);
    app.update();

    assert!(
        app.world().resource::<EditorProject>().documents["ui/revert.hks"]
            .source
            .contains(".opacity(1.0)"),
        "expected `+ Add Property` to insert `.opacity(1.0)` onto post-block chain, got:\n{}",
        app.world().resource::<EditorProject>().documents["ui/revert.hks"].source
    );

    let opacity_row = find_mounted_modifier_row(app.world(), insp_body, "opacity");
    let fx_toggle = app
        .world()
        .get::<UniversalRowChromeState>(opacity_row)
        .unwrap()
        .driver_toggle
        .expect("purple `fx` Driver toggle pill on HksBindable `.opacity`");
    app.world_mut().trigger(Activate { entity: fx_toggle });
    app.world_mut().flush();
    reconcile_right_inspector_in_world(app.world_mut(), insp_body);
    app.update();

    let opacity_row_after = find_mounted_modifier_row(app.world(), insp_body, "opacity");
    let driven_inp = {
        let chrome = app
            .world()
            .get::<UniversalRowChromeState>(opacity_row_after)
            .unwrap();
        assert!(
            chrome.is_whole_driven,
            "clicking purple `fx` toggle must switch `.opacity` into Driven mode (`{{ 1.0 }}`)"
        );
        chrome.driven_input.expect("mounted Driven expression input")
    };
    assert!(
        app.world().resource::<EditorProject>().documents["ui/revert.hks"]
            .source
            .contains(".opacity({ 1.0 })"),
        "expected reactive getter closure `.opacity({{ 1.0 }})`, got:\n{}",
        app.world().resource::<EditorProject>().documents["ui/revert.hks"].source
    );

    // Commit reactive getter expression `fadeAlpha` -> `.opacity({ fadeAlpha })`, then toggle
    // the `fx {}` mode chip to `Immediate` -> `.opacity(fadeAlpha)`!
    app.world_mut().trigger(TextFieldCommitted {
        entity: driven_inp,
        value: "fadeAlpha".into(),
    });
    app.world_mut().flush();
    reconcile_right_inspector_in_world(app.world_mut(), insp_body);
    app.update();
    assert!(
        app.world().resource::<EditorProject>().documents["ui/revert.hks"]
            .source
            .contains(".opacity({ fadeAlpha })")
    );

    let mode_chip = app
        .world()
        .get::<UniversalRowChromeState>(opacity_row_after)
        .unwrap()
        .driven_mode_chip
        .expect("mounted HksBindable expression mode chip (`fx {}` <-> `fx`)");
    app.world_mut().trigger(Activate { entity: mode_chip });
    app.world_mut().flush();
    reconcile_right_inspector_in_world(app.world_mut(), insp_body);
    app.update();
    assert!(
        app.world().resource::<EditorProject>().documents["ui/revert.hks"]
            .source
            .contains(".opacity(fadeAlpha)")
    );
}

#[test]
fn soft_hard_scalar_bounds_raw_spelling_preservation_focus_safety_and_80_undo_cancel() {
    let initial_hks = "global fn view() -> UiNode {\n    canvas {\n        button { text(\"Go\") }.size(.rel(50, 20)).padding(16).opacity(0.850)\n    }\n}\n";
    let (mut app, insp_body) =
        setup_ui_inspector_test_app("ui/bounds.hks", initial_hks, |n| n.callee_name == "button");

    // Pre-fill Undo stack to full 80-entry capacity (`MAX_DOCUMENT_UNDO_ENTRIES`) to prove
    // cancelled scrubs never evict history (Astra §13).
    {
        let mut proj = app.world_mut().resource_mut::<EditorProject>();
        let doc = proj.documents.get_mut("ui/bounds.hks").unwrap();
        for i in 0..MAX_DOCUMENT_UNDO_ENTRIES {
            doc.undo_stack.push(format!("// history_{i}\n{initial_hks}"));
        }
    }

    // 1. Raw spelling preservation: `.opacity(0.850)` displays `"0.850"` verbatim!
    let opacity_row = find_mounted_modifier_row(app.world(), insp_body, "opacity");
    let opacity_scalar = collect_descendants(app.world(), opacity_row)
        .into_iter()
        .find(|&e| app.world().get::<PetalsScalarParts>(e).is_some())
        .expect("mounted opacity PetalsScalarInput");
    {
        let cfg = app.world().get::<ScalarInputConfig>(opacity_scalar).unwrap();
        assert_eq!(cfg.raw_display_text.as_deref(), Some("0.850"));
        assert_eq!(cfg.hard_min, Some(0.0));
        assert_eq!(cfg.hard_max, Some(1.0));
    }

    // 2. Out-of-hard-bounds drafts (`opacity` > 1.0 or < 0.0, `.size(.rel(...))` > 100%) are REJECTED!
    for bad_opacity in ["1.5", "-0.25", "2"] {
        app.world_mut().trigger(ScalarDraftChanged {
            entity: opacity_scalar,
            text: bad_opacity.to_string(),
            validation: ValidationState::Error("out of range".into()),
        });
        app.world_mut().flush();
        app.world_mut().trigger(ScalarValueChange {
            entity: opacity_scalar,
            value: bad_opacity.parse::<f64>().unwrap(),
            formatted: bad_opacity.to_string(),
            committed: true,
        });
        app.world_mut().flush();
    }
    assert_eq!(
        app.world().resource::<EditorProject>().documents["ui/bounds.hks"].source,
        initial_hks,
        "out-of-hard-bounds opacity writes must NEVER corrupt `.hks` source!"
    );

    let size_row = find_mounted_modifier_row(app.world(), insp_body, "size");
    let rel_width_scalar = collect_descendants(app.world(), size_row)
        .into_iter()
        .find(|&e| app.world().get::<PetalsScalarParts>(e).is_some())
        .expect("mounted .size(.rel(50, 20)) Width PetalsScalarInput");
    assert_eq!(
        app.world()
            .get::<ScalarInputConfig>(rel_width_scalar)
            .unwrap()
            .hard_max,
        Some(100.0)
    );
    app.world_mut().trigger(ScalarValueChange {
        entity: rel_width_scalar,
        value: 150.0,
        formatted: "150".into(),
        committed: true,
    });
    app.world_mut().flush();
    assert_eq!(
        app.world().resource::<EditorProject>().documents["ui/bounds.hks"].source,
        initial_hks,
        "relative UI width > 100% must be rejected by NumericContract::bounded(0.0, 100.0)!"
    );

    // 3. Scrub + Cancel (`Escape`) at 80 Undo entries: restores pre-scrub source with ZERO history eviction!
    let padding_row = find_mounted_modifier_row(app.world(), insp_body, "padding");
    let padding_scalar = collect_descendants(app.world(), padding_row)
        .into_iter()
        .find(|&e| app.world().get::<PetalsScalarParts>(e).is_some())
        .expect("mounted padding PetalsScalarInput");
    for v in [24.0, 32.0, 48.0] {
        app.world_mut().trigger(ScalarValueChange {
            entity: padding_scalar,
            value: v,
            formatted: format!("{}", v as i32),
            committed: false,
        });
        app.world_mut().flush();
    }
    assert!(
        app.world().resource::<EditorProject>().documents["ui/bounds.hks"]
            .source
            .contains(".padding(48.0)"),
        "expected live scrub preview `.padding(48.0)`, got:\n{}",
        app.world().resource::<EditorProject>().documents["ui/bounds.hks"].source
    );
    app.world_mut().trigger(ScalarEditCancelled {
        entity: padding_scalar,
        restored_text: "16".into(),
    });
    app.world_mut().flush();
    reconcile_right_inspector_in_world(app.world_mut(), insp_body);
    app.update();
    assert!(
        app.world().get_entity(padding_scalar).is_ok(),
        "padding PetalsScalarInput entity must remain mounted across scrub cancel reconciliation"
    );
    {
        let doc = &app.world().resource::<EditorProject>().documents["ui/bounds.hks"];
        assert_eq!(doc.source, initial_hks);
        assert_eq!(doc.undo_stack.len(), MAX_DOCUMENT_UNDO_ENTRIES);
        assert!(doc.undo_stack[0].starts_with("// history_0\n"));
    }

    // 4. Soft vs Hard bounds on `.padding`: value `256` (> `soft_max` 128.0, <= `hard_max` 10000.0)
    //    is ACCEPTED via multi-frame scrub + commit and coalesces into 1 Undo step!
    let pad_cfg = app.world().get::<ScalarInputConfig>(padding_scalar).unwrap();
    assert!(256.0 > pad_cfg.soft_max.unwrap() && 256.0 <= pad_cfg.hard_max.unwrap());
    for (v, committed) in [(32.0, false), (64.0, false), (128.0, false), (256.0, true)] {
        app.world_mut().trigger(ScalarValueChange {
            entity: padding_scalar,
            value: v,
            formatted: format!("{}", v as i32),
            committed,
        });
        app.world_mut().flush();
    }
    assert!(
        app.world().resource::<EditorProject>().documents["ui/bounds.hks"]
            .source
            .contains(".padding(256.0)"),
        "expected committed `.padding(256.0)`, got:\n{}",
        app.world().resource::<EditorProject>().documents["ui/bounds.hks"].source
    );

    // 1-step `Cmd+Z` restores `.padding(16)`!
    assert!(
        app.world_mut()
            .resource_mut::<EditorProject>()
            .documents
            .get_mut("ui/bounds.hks")
            .unwrap()
            .undo()
    );
    assert_eq!(
        app.world().resource::<EditorProject>().documents["ui/bounds.hks"].source,
        initial_hks
    );

    // 5. Focus safety on `TextureFilter`: focusing `TextureFilter` and reconciling repeatedly
    //    keeps the exact `TextureFilter` `EditableText` entity alive without focus loss!
    let tex_filter_input = collect_descendants(app.world(), insp_body)
        .into_iter()
        .find(|&e| {
            app.world()
                .get::<UiDraftInput>(e)
                .is_some_and(|d| d.0 == UiDraftField::TextureFilter)
        })
        .expect("mounted TextureFilter input");
    app.world_mut()
        .resource_mut::<InputFocus>()
        .set(tex_filter_input, FocusCause::Navigated);
    app.world_mut()
        .resource_mut::<UiEditorState>()
        .texture_filter = "btn".into();
    reconcile_right_inspector_in_world(app.world_mut(), insp_body);
    app.update();
    assert!(
        app.world().get_entity(tex_filter_input).is_ok(),
        "TextureFilter entity must NEVER be despawned while typing filter queries!"
    );
    assert_eq!(
        app.world().resource::< InputFocus >().get(),
        Some(tex_filter_input)
    );
}

#[test]
fn button_overload_switch_handles_explicit_empty_parens_comments_and_stale_tokens_safely() {
    // 1. `button() { text("Save") }` (explicit empty parens!) -> `button(0) { text("Save") }`
    //    (NEVER `button(0)() { ... }`!) -> back to `button { text("Save") }`, plus stale token rejection!
    let initial_empty_parens =
        "global fn view() -> UiNode {\n    canvas {\n        button() { text(\"Save\") }.padding(12)\n    }\n}\n";
    let (mut app, insp_body) = setup_ui_inspector_test_app(
        "ui/overload.hks",
        initial_empty_parens,
        |n| n.callee_name == "button",
    );

    let (event_target, target_address, valid_token) = {
        let w = app.world();
        let add_btn = collect_descendants(w, insp_body)
            .into_iter()
            .find_map(|e| w.get::<UniversalAddPropertyButton>(e))
            .expect("mounted UniversalAddPropertyButton");
        (
            add_btn.event_target,
            add_btn.target_address.clone(),
            add_btn.token,
        )
    };

    // Stale/zero `InteractionToken::default()` MUST be rejected for both OverloadSelected and AddModifier!
    app.world_mut().trigger(UniversalOverloadSelected {
        entity: event_target,
        target_address: target_address.clone(),
        signature: SignatureKey::new("button(Any,()->Unit)"),
        token: InteractionToken::default(),
    });
    app.world_mut().trigger(UniversalAddModifierRequested {
        entity: event_target,
        target_address: target_address.clone(),
        method_name: "opacity".into(),
        token: InteractionToken::default(),
    });
    app.world_mut().flush();
    assert_eq!(
        app.world().resource::<EditorProject>().documents["ui/overload.hks"].source,
        initial_empty_parens,
        "stale InteractionToken::default() must be rejected without mutating source"
    );

    // Valid overload switch `button() { text("Save") }` -> `button(0) { text("Save") }`!
    let pre_switch_valid_token = valid_token;
    app.world_mut().trigger(UniversalOverloadSelected {
        entity: event_target,
        target_address: target_address.clone(),
        signature: SignatureKey::new("button(Any,()->Unit)"),
        token: pre_switch_valid_token,
    });
    app.world_mut().flush();
    reconcile_right_inspector_in_world(app.world_mut(), insp_body);
    app.update();

    let after_switch_to_1arg =
        "global fn view() -> UiNode {\n    canvas {\n        button(0) { text(\"Save\") }.padding(12)\n    }\n}\n";
    assert_eq!(
        app.world().resource::<EditorProject>().documents["ui/overload.hks"].source,
        after_switch_to_1arg,
        "switching `button() {{ ... }}` to `button(Any,()->Unit)` must NEVER emit `button(0)() {{ ... }}`"
    );

    // P1-E (a): A FORMERLY VALID, delayed event carrying `pre_switch_valid_token` MUST be rejected
    // after the overload switch retired the session form generation and immutable anchor!
    app.world_mut().trigger(UniversalOverloadSelected {
        entity: event_target,
        target_address: target_address.clone(),
        signature: SignatureKey::new("button(()->Unit)"),
        token: pre_switch_valid_token,
    });
    app.world_mut().trigger(UniversalAddModifierRequested {
        entity: event_target,
        target_address: target_address.clone(),
        method_name: "opacity".into(),
        token: pre_switch_valid_token,
    });
    app.world_mut().flush();
    assert_eq!(
        app.world().resource::<EditorProject>().documents["ui/overload.hks"].source,
        after_switch_to_1arg,
        "formerly valid delayed token from pre-switch generation must be rejected without mutating source"
    );

    // Capture a real live token while at `button(0) { ... }`, verify 1 root parameter row (`Value`)
    // is mounted, then perform `Cmd+Z` Undo back to `button() { text("Save") }.padding(12)`!
    let token_before_undo = collect_descendants(app.world(), insp_body)
        .into_iter()
        .find_map(|e| app.world().get::<UniversalAddPropertyButton>(e))
        .unwrap()
        .token;
    {
        let w = app.world();
        let root_param_rows_before: usize = collect_descendants(w, insp_body)
            .into_iter()
            .filter_map(|e| w.get::<UniversalFormState>(e))
            .map(|fs| {
                fs.rows
                    .keys()
                    .filter(|addr| matches!(addr.path.segments(), [PathSegment::RootProp(_)]))
                    .count()
            })
            .sum();
        assert_eq!(
            root_param_rows_before, 1,
            "at `button(0)` the 1-arg `button(Any,()->Unit)` overload must mount 1 root parameter row"
        );
    }
    {
        let mut proj = app.world_mut().resource_mut::<EditorProject>();
        assert!(proj.documents.get_mut("ui/overload.hks").unwrap().undo());
    }
    {
        let src = app.world().resource::<EditorProject>().documents["ui/overload.hks"]
            .source
            .clone();
        let mut st = app.world_mut().resource_mut::<UiEditorState>();
        st.model = parse_ui_document(&src, (1920, 1080));
    }
    reconcile_right_inspector_in_world(app.world_mut(), insp_body);
    app.update();

    // P1-E (b): After `Cmd+Z` Undo back to `button() { ... }`, `selected_overloads` MUST NOT
    // override the 0-arg parsed call shape — the mounted inspector immediately reflects
    // `button(()->Unit)` (zero root parameter rows mounted!), AND firing the formerly valid
    // `token_before_undo` after reconciliation MUST be rejected because its immutable
    // `origin_anchor.source_generation` is stale!
    {
        let w = app.world();
        let root_param_rows: usize = collect_descendants(w, insp_body)
            .into_iter()
            .filter_map(|e| w.get::<UniversalFormState>(e))
            .map(|fs| {
                fs.rows
                    .keys()
                    .filter(|addr| {
                        matches!(addr.path.segments(), [PathSegment::RootProp(_)])
                    })
                    .count()
            })
            .sum();
        assert_eq!(
            root_param_rows, 0,
            "Cmd+Z Undo from `button(0)` back to `button()` must immediately display 0-arg `button(()->Unit)`"
        );
    }
    app.world_mut().trigger(UniversalOverloadSelected {
        entity: event_target,
        target_address: target_address.clone(),
        signature: SignatureKey::new("button(Any,()->Unit)"),
        token: token_before_undo,
    });
    app.world_mut().trigger(UniversalAddModifierRequested {
        entity: event_target,
        target_address: target_address.clone(),
        method_name: "opacity".into(),
        token: token_before_undo,
    });
    app.world_mut().flush();
    assert_eq!(
        app.world().resource::<EditorProject>().documents["ui/overload.hks"].source,
        initial_empty_parens,
        "formerly valid token minted before Cmd+Z Undo must be rejected via immutable origin_anchor generation check"
    );

    // Switch forward again to `button(0)` and then back to `button { text("Save") }.padding(12)`!
    let token_after_undo = collect_descendants(app.world(), insp_body)
        .into_iter()
        .find_map(|e| app.world().get::<UniversalAddPropertyButton>(e))
        .unwrap()
        .token;
    app.world_mut().trigger(UniversalOverloadSelected {
        entity: event_target,
        target_address: target_address.clone(),
        signature: SignatureKey::new("button(Any,()->Unit)"),
        token: token_after_undo,
    });
    app.world_mut().flush();
    reconcile_right_inspector_in_world(app.world_mut(), insp_body);
    app.update();

    let token2 = collect_descendants(app.world(), insp_body)
        .into_iter()
        .find_map(|e| app.world().get::<UniversalAddPropertyButton>(e))
        .unwrap()
        .token;
    app.world_mut().trigger(UniversalOverloadSelected {
        entity: event_target,
        target_address,
        signature: SignatureKey::new("button(()->Unit)"),
        token: token2,
    });
    app.world_mut().flush();
    reconcile_right_inspector_in_world(app.world_mut(), insp_body);
    app.update();
    assert_eq!(
        app.world().resource::<EditorProject>().documents["ui/overload.hks"].source,
        "global fn view() -> UiNode {\n    canvas {\n        button { text(\"Save\") }.padding(12)\n    }\n}\n"
    );

    // 2. Comment inside call-head parens: `button(/* keep */) { text("Save") }` <->
    //    `button(/* keep */ 0) { text("Save") }` preserves `/* keep */` in BOTH directions!
    let initial_comment_parens =
        "global fn view() -> UiNode {\n    canvas {\n        button(/* keep */) { text(\"Save\") }\n    }\n}\n";
    let (mut app_c, insp_c) = setup_ui_inspector_test_app(
        "ui/comment_btn.hks",
        initial_comment_parens,
        |n| n.callee_name == "button",
    );
    let (ev_target_c, addr_c, tok_c1) = {
        let w = app_c.world();
        let b = collect_descendants(w, insp_c)
            .into_iter()
            .find_map(|e| w.get::<UniversalAddPropertyButton>(e))
            .unwrap();
        (b.event_target, b.target_address.clone(), b.token)
    };
    app_c.world_mut().trigger(UniversalOverloadSelected {
        entity: ev_target_c,
        target_address: addr_c.clone(),
        signature: SignatureKey::new("button(Any,()->Unit)"),
        token: tok_c1,
    });
    app_c.world_mut().flush();
    reconcile_right_inspector_in_world(app_c.world_mut(), insp_c);
    app_c.update();
    assert_eq!(
        app_c.world().resource::<EditorProject>().documents["ui/comment_btn.hks"].source,
        "global fn view() -> UiNode {\n    canvas {\n        button(/* keep */ 0) { text(\"Save\") }\n    }\n}\n"
    );

    let tok_c2 = collect_descendants(app_c.world(), insp_c)
        .into_iter()
        .find_map(|e| app_c.world().get::<UniversalAddPropertyButton>(e))
        .unwrap()
        .token;
    app_c.world_mut().trigger(UniversalOverloadSelected {
        entity: ev_target_c,
        target_address: addr_c,
        signature: SignatureKey::new("button(()->Unit)"),
        token: tok_c2,
    });
    app_c.world_mut().flush();
    reconcile_right_inspector_in_world(app_c.world_mut(), insp_c);
    app_c.update();
    assert_eq!(
        app_c.world().resource::<EditorProject>().documents["ui/comment_btn.hks"].source,
        initial_comment_parens
    );
}

#[test]
fn ui_schema_cache_invalidates_on_range_default_and_struct_attr_changes_and_escapes_literal_dollar_brace()
{
    let v1_hks = r#"
global struct BadgeTheme {
    @:range(0, 50)
    radius: Int = 8,
}

global fn view() -> UiNode {
    canvas {
        image("ui/old_btn").padding(16)
    }
}

/// Primary counter badge
global fn badge(@:range(0, 100) value: Int = 10) -> UiNode {
    text("v")
}
"#;
    let (mut app, insp_body) =
        setup_ui_inspector_test_app("ui/live_meta.hks", v1_hks, |n| n.callee_name == "image");

    let badge_key = CallableKey::global(ScriptDomain::Ui, "badge");
    let gen_v1 = {
        let sess = &app.world().resource::<UiEditorInspectorSession>().session;
        let inv = sess.resolve_invocation_schema(&badge_key).expect("badge v1");
        let ov = &inv.overloads[0];
        assert_eq!(
            ov.projections[0].property.numeric.unwrap().authoring.hard_max,
            Some(100.0)
        );
        assert_eq!(
            ov.params[0].omission,
            ParameterOmission::DefaultConst(hiraku_schema::PropertyLiteral::Number(
                NumericLiteral::Int(10)
            ))
        );
        let st = sess
            .resolve_struct_schema(&StructSchemaRef::from("BadgeTheme"))
            .expect("BadgeTheme v1");
        assert_eq!(
            st.field("radius")
                .unwrap()
                .property
                .numeric
                .unwrap()
                .authoring
                .hard_max,
            Some(50.0)
        );
        sess.form_generation()
    };

    // 1. Editing ONLY function body statements (`.padding(16)` -> `.padding(32)`) MUST NOT bump
    //    `form_generation`!
    let body_only_edit = v1_hks.replace(".padding(16)", ".padding(32)");
    let body_outline = parse_ui_document(&body_only_edit, (1920, 1080)).outline;
    app.world_mut()
        .resource_mut::<UiEditorInspectorSession>()
        .sync_document_schemas("ui/live_meta.hks", &body_only_edit, &body_outline);
    assert_eq!(
        app.world()
            .resource::<UiEditorInspectorSession>()
            .session
            .form_generation(),
        gen_v1,
        "function-body-only widget edits must keep `form_generation` stable"
    );

    // 2. P1-H: Changing `@:range(0, 100) value: Int = 10` -> `@:range(0, 20) value: Int = 15`
    //    (and struct `@:range(0, 50) radius: Int = 8` -> `@:range(0, 12) radius: Int = 4`) while
    //    parameter name & type stay identical MUST immediately invalidate and re-harvest!
    let v2_hks = v1_hks
        .replace("@:range(0, 100) value: Int = 10", "@:range(0, 20) value: Int = 15")
        .replace("radius: Int = 8", "radius: Int = 4")
        .replace("@:range(0, 50)", "@:range(0, 12)");
    let v2_outline = parse_ui_document(&v2_hks, (1920, 1080)).outline;
    app.world_mut()
        .resource_mut::<UiEditorInspectorSession>()
        .sync_document_schemas("ui/live_meta.hks", &v2_hks, &v2_outline);
    {
        let sess = &app.world().resource::<UiEditorInspectorSession>().session;
        assert!(sess.form_generation() > gen_v1);
        let inv = sess.resolve_invocation_schema(&badge_key).expect("badge v2");
        let ov = &inv.overloads[0];
        assert_eq!(
            ov.projections[0].property.numeric.unwrap().authoring.hard_max,
            Some(20.0),
            "updated @:range(0, 20) must take effect immediately in UiEditorInspectorSession"
        );
        assert_eq!(
            ov.params[0].omission,
            ParameterOmission::DefaultConst(hiraku_schema::PropertyLiteral::Number(
                NumericLiteral::Int(15)
            )),
            "updated `= 15` parameter default must take effect immediately in UiEditorInspectorSession"
        );
        let st = sess
            .resolve_struct_schema(&StructSchemaRef::from("BadgeTheme"))
            .expect("BadgeTheme v2");
        assert_eq!(
            st.field("radius")
                .unwrap()
                .property
                .numeric
                .unwrap()
                .authoring
                .hard_max,
            Some(12.0)
        );
    }

    // 3. Literal texture string escaping (`encode_hks_ui_string_literal` + session-backed
    //    `on_quick_texture_activated`): `ui/${hero}/btn` MUST escape `${` as `\${` through the
    //    real mounted `UiQuickTextureBinding` so undefined `hero` is NEVER evaluated as an HKS
    //    string interpolation identifier!
    let encoded = encode_hks_ui_string_literal("ui/${hero}/btn");
    assert_eq!(encoded, "\"ui/\\${hero}/btn\"");

    reconcile_right_inspector_in_world(app.world_mut(), insp_body);
    app.update();
    let quick_group = collect_descendants(app.world(), insp_body)
        .into_iter()
        .find(|&e| app.world().get::<super::modifiers::UiQuickTextureBinding>(e).is_some())
        .expect("mounted UiQuickTextureBinding chip group");
    app.world_mut().trigger(QuickPickActivated {
        entity: quick_group,
        value: "ui/${hero}/btn".into(),
    });
    app.world_mut().flush();

    let updated_src = app.world().resource::<EditorProject>().documents["ui/live_meta.hks"]
        .source
        .clone();
    assert!(
        updated_src.contains("image(\"ui/\\${hero}/btn\").padding(16)"),
        "expected `on_quick_texture_activated` to emit escaped `\"ui/\\${{hero}}/btn\"`, got:\n{updated_src}"
    );
    let ui_diags = hiraku_engine::authoring::check_ui_source("ui/live_meta.hks", &updated_src);
    assert!(
        ui_diags.is_empty(),
        "escaped `${{hero}}` asset path must compile cleanly with zero undefined-variable errors, got: {ui_diags:?}"
    );
}

#[test]
fn quick_texture_enforces_driver_and_token_protection_and_overload_switch_handles_trailing_comma() {
    use super::modifiers::UiQuickTextureBinding;
    use crate::ui::universal_inspector::{UniversalPropertyAction, UniversalPropertyEdited};
    use bevy::ui::InteractionDisabled;

    // 1. `P0-02` (a): `image(currentTexture)` — Quick Texture chips MUST be disabled with a driven
    //    notice, and firing `QuickPickActivated` MUST NOT overwrite `currentTexture`!
    let driven_image_hks = "global fn view(currentTexture: String) -> UiNode {\n    canvas {\n        image(currentTexture).padding(16)\n    }\n}\n";
    let (mut app_img, insp_img) = setup_ui_inspector_test_app(
        "ui/driven_img.hks",
        driven_image_hks,
        |n| n.callee_name == "image",
    );
    let img_quick_group = collect_descendants(app_img.world(), insp_img)
        .into_iter()
        .find(|&e| app_img.world().get::<UiQuickTextureBinding>(e).is_some())
        .expect("mounted Quick Texture group on driven image");
    assert!(
        app_img
            .world()
            .get::<UiQuickTextureBinding>(img_quick_group)
            .unwrap()
            .is_driven
    );
    assert!(
        app_img
            .world()
            .get::<InteractionDisabled>(img_quick_group)
            .is_some(),
        "Quick Texture chip group must carry InteractionDisabled when image(currentTexture) is driven"
    );
    for ch in app_img
        .world()
        .get::<Children>(img_quick_group)
        .map(|c| c.to_vec())
        .unwrap_or_default()
    {
        assert!(
            app_img.world().get::<InteractionDisabled>(ch).is_some(),
            "every Quick Texture chip child must carry InteractionDisabled when driven"
        );
    }
    app_img.world_mut().trigger(QuickPickActivated {
        entity: img_quick_group,
        value: "ui/btn_hover".into(),
    });
    app_img.world_mut().flush();
    assert_eq!(
        app_img.world().resource::<EditorProject>().documents["ui/driven_img.hks"].source,
        driven_image_hks,
        "QuickPickActivated must NEVER overwrite driven `image(currentTexture)`!"
    );
    assert!(
        app_img.world().resource::<EditorProject>().documents["ui/driven_img.hks"]
            .undo_stack
            .is_empty()
    );

    // 2. `P0-02` (b): `button { text("Play") }.buttonImage(resolveTexture())` — Quick Texture chips
    //    MUST be disabled and reject `QuickPickActivated`!
    let driven_btn_hks = "fn resolveTexture() -> String { \"ui/a\" }\nglobal fn view() -> UiNode {\n    canvas {\n        button { text(\"Play\") }.buttonImage(resolveTexture())\n    }\n}\n";
    let (mut app_btn, insp_btn) = setup_ui_inspector_test_app(
        "ui/driven_btn.hks",
        driven_btn_hks,
        |n| n.callee_name == "button",
    );
    let btn_quick_group = collect_descendants(app_btn.world(), insp_btn)
        .into_iter()
        .find(|&e| app_btn.world().get::<UiQuickTextureBinding>(e).is_some())
        .expect("mounted Quick Texture group on driven .buttonImage(resolveTexture())");
    assert!(
        app_btn
            .world()
            .get::<UiQuickTextureBinding>(btn_quick_group)
            .unwrap()
            .is_driven
    );
    assert!(
        app_btn
            .world()
            .get::<InteractionDisabled>(btn_quick_group)
            .is_some()
    );
    app_btn.world_mut().trigger(QuickPickActivated {
        entity: btn_quick_group,
        value: "ui/override".into(),
    });
    app_btn.world_mut().flush();
    assert_eq!(
        app_btn.world().resource::<EditorProject>().documents["ui/driven_btn.hks"].source,
        driven_btn_hks,
        "QuickPickActivated must NEVER overwrite driven `.buttonImage(resolveTexture())`!"
    );

    // 3. `P0-02` (c): Stale Quick Texture token & changed selection rejection on writable `image`!
    let lit_two_imgs_hks = "global fn view() -> UiNode {\n    canvas {\n        image(\"ui/first\").opacity(0.8)\n        image(\"ui/second\")\n    }\n}\n";
    let (mut app_lit, insp_lit) = setup_ui_inspector_test_app(
        "ui/lit_imgs.hks",
        lit_two_imgs_hks,
        |n| n.callee_name == "image" && n.content_literal.as_deref() == Some("ui/first"),
    );
    let lit_quick_group = collect_descendants(app_lit.world(), insp_lit)
        .into_iter()
        .find(|&e| app_lit.world().get::<UiQuickTextureBinding>(e).is_some())
        .expect("mounted writable Quick Texture group");

    // First click succeeds and bumps `form_generation`, retiring `lit_quick_group`'s token!
    app_lit.world_mut().trigger(QuickPickActivated {
        entity: lit_quick_group,
        value: "ui/updated_first".into(),
    });
    app_lit.world_mut().flush();
    let after_first_pick = app_lit.world().resource::<EditorProject>().documents["ui/lit_imgs.hks"]
        .source
        .clone();
    assert!(after_first_pick.contains("image(\"ui/updated_first\").opacity(0.8)"));

    // Delayed second event on the pre-reconcile `lit_quick_group` (retired token) MUST be rejected!
    app_lit.world_mut().trigger(QuickPickActivated {
        entity: lit_quick_group,
        value: "ui/stale_replay".into(),
    });
    app_lit.world_mut().flush();
    assert_eq!(
        app_lit.world().resource::<EditorProject>().documents["ui/lit_imgs.hks"].source,
        after_first_pick,
        "delayed QuickPickActivated carrying pre-commit retired token must be rejected"
    );

    // Reconcile fresh group, then switch `selected_widget` to the second `image("ui/second")`
    // BEFORE a queued event fires on the first widget's group -> MUST be rejected!
    reconcile_right_inspector_in_world(app_lit.world_mut(), insp_lit);
    app_lit.update();
    let fresh_first_group = collect_descendants(app_lit.world(), insp_lit)
        .into_iter()
        .find(|&e| app_lit.world().get::<UiQuickTextureBinding>(e).is_some())
        .unwrap();
    let second_id = app_lit
        .world()
        .resource::<UiEditorState>()
        .model
        .nodes
        .iter()
        .find(|n| n.content_literal.as_deref() == Some("ui/second"))
        .unwrap()
        .id;
    app_lit
        .world_mut()
        .resource_mut::<UiEditorState>()
        .selected_widget = Some(second_id);
    app_lit.world_mut().trigger(QuickPickActivated {
        entity: fresh_first_group,
        value: "ui/wrong_target".into(),
    });
    app_lit.world_mut().flush();
    assert_eq!(
        app_lit.world().resource::<EditorProject>().documents["ui/lit_imgs.hks"].source,
        after_first_pick,
        "delayed QuickPickActivated after widget selection changed must never mutate either widget"
    );

    // 4. `P1-04` (`ui_editor` CancelScrub ownership): start an active scrub on `.opacity(0.8)` of
    //    `image("ui/updated_first")`, then deliver a stale-token `CancelScrub` and a wrong-address
    //    `CancelScrub` -> the active `.opacity` scrub MUST remain intact!
    let first_id = app_lit
        .world()
        .resource::<UiEditorState>()
        .model
        .nodes
        .iter()
        .find(|n| n.content_literal.as_deref() == Some("ui/updated_first"))
        .unwrap()
        .id;
    app_lit
        .world_mut()
        .resource_mut::<UiEditorState>()
        .selected_widget = Some(first_id);
    reconcile_right_inspector_in_world(app_lit.world_mut(), insp_lit);
    app_lit.update();

    let opacity_row = find_mounted_modifier_row(app_lit.world(), insp_lit, "opacity");
    let opacity_scalar = collect_descendants(app_lit.world(), opacity_row)
        .into_iter()
        .find(|&e| app_lit.world().get::<PetalsScalarParts>(e).is_some())
        .expect("mounted opacity scalar");
    app_lit.world_mut().trigger(ScalarValueChange {
        entity: opacity_scalar,
        value: 0.5,
        formatted: "0.5".into(),
        committed: false,
    });
    app_lit.world_mut().flush();
    assert!(
        app_lit.world().resource::<EditorProject>().documents["ui/lit_imgs.hks"]
            .source
            .contains(".opacity(0.5)")
    );

    let (form_host, valid_tok, op_addr, op_schema) = {
        let w = app_lit.world();
        let fs_ent = collect_descendants(w, insp_lit)
            .into_iter()
            .find(|&e| w.get::<UniversalFormState>(e).is_some())
            .unwrap();
        let fs = w.get::<UniversalFormState>(fs_ent).unwrap();
        let (addr, _) = fs
            .rows
            .iter()
            .find(|(a, _)| a.path.segments() == [PathSegment::Modifier("opacity".into())])
            .unwrap();
        let tok = w
            .get::<UiQuickTextureBinding>(
                collect_descendants(w, insp_lit)
                    .into_iter()
                    .find(|&e| w.get::<UiQuickTextureBinding>(e).is_some())
                    .unwrap(),
            )
            .unwrap()
            .token;
        let schema =
            hiraku_schema::PropertySchema::new("opacity", hiraku_schema::ValueDomain::Float);
        (fs_ent, tok, addr.clone(), schema)
    };
    let parent_observer_host = app_lit.world().get::<ChildOf>(form_host).unwrap().parent();

    // Stale token CancelScrub -> ignored!
    app_lit.world_mut().trigger(UniversalPropertyEdited {
        entity: parent_observer_host,
        address: op_addr.clone(),
        schema: op_schema.clone(),
        action: UniversalPropertyAction::CancelScrub,
        committed: false,
        anchor: None,
        token: InteractionToken::default(),
        source_control: opacity_scalar,
    });
    // Valid token, wrong address (`rotation` instead of `opacity`) -> ignored!
    let wrong_addr = op_addr.with_path(crate::model::universal_inspector::PropertyPath::modifier(
        "rotation",
    ));
    app_lit.world_mut().trigger(UniversalPropertyEdited {
        entity: parent_observer_host,
        address: wrong_addr,
        schema: op_schema,
        action: UniversalPropertyAction::CancelScrub,
        committed: false,
        anchor: None,
        token: valid_tok,
        source_control: opacity_scalar,
    });
    app_lit.world_mut().flush();
    assert!(
        app_lit.world().resource::<EditorProject>().documents["ui/lit_imgs.hks"]
            .source
            .contains(".opacity(0.5)"),
        "stale-token or mismatched-address CancelScrub must NEVER cancel an active scrub!"
    );

    // 5. §4.3 `P2`: `button(/* keep */ 0,) { text("Save") }` (with trailing comma!) switches
    //    cleanly to 0-arg `button(/* keep */) { text("Save") }` while preserving `/* keep */`!
    let trailing_comma_hks =
        "global fn view() -> UiNode {\n    canvas {\n        button(/* keep */ 0,) { text(\"Save\") }\n    }\n}\n";
    let (mut app_tc, insp_tc) = setup_ui_inspector_test_app(
        "ui/trailing_comma_btn.hks",
        trailing_comma_hks,
        |n| n.callee_name == "button",
    );
    let (ev_target_tc, addr_tc, tok_tc) = {
        let w = app_tc.world();
        let b = collect_descendants(w, insp_tc)
            .into_iter()
            .find_map(|e| w.get::<UniversalAddPropertyButton>(e))
            .unwrap();
        (b.event_target, b.target_address.clone(), b.token)
    };
    app_tc.world_mut().trigger(UniversalOverloadSelected {
        entity: ev_target_tc,
        target_address: addr_tc,
        signature: SignatureKey::new("button(()->Unit)"),
        token: tok_tc,
    });
    app_tc.world_mut().flush();
    reconcile_right_inspector_in_world(app_tc.world_mut(), insp_tc);
    app_tc.update();
    assert_eq!(
        app_tc.world().resource::<EditorProject>().documents["ui/trailing_comma_btn.hks"].source,
        "global fn view() -> UiNode {\n    canvas {\n        button(/* keep */) { text(\"Save\") }\n    }\n}\n"
    );
}
