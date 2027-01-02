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
    UniversalFormState, UniversalInspectorPlugin, UniversalRowChromeState,
    UniversalStatementHeader,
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
    CallableKey, CallableRole, ColorEncoding, NumericLiteral, ParameterOmission, ScriptDomain,
    StructSchemaRef,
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
                "        checkbox(false).size(36, 36).onChange {handler}\n"
            ));
        } else if handler.contains("v: String") {
            widgets.push_str(&format!(
                "        textInput(\"\").size(240, 40).onChange {handler}\n"
            ));
        } else {
            widgets.push_str(&format!(
                "        slider(0.5, 0.0, 1.0).size(240, 32).onChange {handler}\n"
            ));
        }
    }
    let settings_hks = format!(
        "@:context(modal: Modal<Unit, Unit>)\nglobal fn view() -> UiNode {{\n    box {{\n{widgets}    }}.onBack {{ modal.close(()) }}\n}}\n"
    );
    std::fs::create_dir_all(assets.join("ui")).unwrap();
    std::fs::write(assets.join("ui/settings.hks"), settings_hks).unwrap();
    std::fs::write(
        assets.join("startup.hks"),
        "ui.set(roles.settings, @ui.settings.view)\nui.openRole(roles.settings, ())\n\"Narrator\": \"ok\"\n",
    )
    .unwrap();

    hiraku_engine::validate_configured_story_project(&assets, "settings.hson", "startup.hks")
        .expect("all ON_CHANGE_PRESETS must pass engine validation");

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn on_click_presets_and_custom_extra_gallery_pass_engine_validation() {
    let idx = AuthoringIndex::default();

    let close_act = parse_ui_action("modal.close(\"extra\")", "ui/title.hks", &idx);
    assert_eq!(
        close_act,
        UiCallbackAction::CloseModal {
            result: Some(ValueExpr::string("extra")),
        }
    );
    assert_eq!(render_ui_callback_action(&close_act), "modal.close(\"extra\")");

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

@:context(modal: Modal<Unit, Unit>)
global fn view() -> UiNode {
    box {
        column {
            button { text("CG 1") }.size(200, 60).visible(profile.read<Bool>("cg_01") ?: false).enabled(profile.read<Bool>("cg_01") ?: false).onClick { viewing = "bg/default" }
            button { text("Close CG") }.size(200, 60).visible(viewing != "").onClick { viewing = "" }
            button { text("Play BGM") }.size(200, 60).onClick { audio.playBgm("theme"); () }
            button { text("Stop BGM") }.size(200, 60).onClick { audio.stopBgm(); () }
            button { text("Save") }.size(200, 60).onClick { storage.save("slot_1") }
            button { text("Load") }.size(200, 60).onClick { storage.load("slot_1") }
            button { text("Delete") }.size(200, 60).onClick { storage.delete("slot_1") }
            button { text("Ask Exit") }.size(200, 60).onClick { profile.write("prefs/ask_exit", false) }
            button { text("Auto") }.size(200, 60).onClick { preferences.setAutoDialogue(!dialogue.autoEnabled); () }
            button { text("Skip") }.size(200, 60).onClick { preferences.setFastForward(!dialogue.fastForwardEnabled); () }
            button { text("Hide") }.size(200, 60).onClick { story.hideInterface(); () }
            button { text("Voice") }.size(200, 60).onClick { audio.playVoice(dialogue.voice); () }
            button { text("Exit") }.size(200, 60).onClick { exit() }
            button { text("Back") }.size(200, 60).onClick { modal.close(()) }
        }
    }.onBack { modal.close(()) }
}
"#;
    let title_hks = r#"@:context(modal: Modal<Unit, String>)
global fn view() -> UiNode {
    box {
        column {
            text("CLEARED").visible(profile.read<Bool>("end_true") ?: false)
            button { text("Start") }.size(200, 60).onClick { modal.close("newGame") }
            button { text("Extra Direct") }.size(200, 60).onClick { ui.open(@root.ui.extra.view, ()) }
            button { text("Extra Via Close") }.size(200, 60).onClick { modal.close("extra") }
        }
    }
}
"#;
    std::fs::write(assets.join("ui/extra.hks"), extra_hks).unwrap();
    std::fs::write(assets.join("ui/title.hks"), title_hks).unwrap();
    std::fs::write(
        assets.join("startup.hks"),
        "let action = ui.open(@root.ui.title.view, ())\nif action == \"extra\" {\n    ui.open(@root.ui.extra.view, ())\n}\n\"Narrator\": \"ok\"\n",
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

    // 3. ui.open (always 2-arg with props), ui.openRole (typed roles.* with props) & modal.close(...)
    for raw in [
        "ui.open(@ui.settings.view, ())",
        "ui.open(@ui.confirm.view, .{ prompt: \"Exit?\" })",
        "ui.openRole(roles.history, ())",
        "modal.close(())",
        "modal.close(true)",
    ] {
        let parsed = parse_ui_action(raw, "ui/menu.hks", &index);
        assert!(matches!(
            parsed,
            UiCallbackAction::Invoke {
                operation: Operation::Ui(UiCommand::Open { .. } | UiCommand::OpenRole { .. }),
                ..
            } | UiCallbackAction::CloseModal { .. }
        ));
        assert_eq!(render_ui_callback_action(&parsed), raw);
    }
    // Legacy 1-arg `ui.open` and `.role` forms upgrade to valid 2-arg 0.5.0 calls on render.
    assert_eq!(
        render_ui_callback_action(&parse_ui_action("ui.open(@ui.settings.view)", "ui/menu.hks", &index)),
        "ui.open(@ui.settings.view, ())"
    );
    assert_eq!(
        render_ui_callback_action(&parse_ui_action("ui.open(.history)", "ui/menu.hks", &index)),
        "ui.openRole(roles.history, ())"
    );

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
    for phantom in ["borderColor", "borderRadius", "borderWidth", "at", "centered", "stretch"] {
        assert!(ui_modifier_spec(phantom).is_none());
        assert_eq!(ui_color_encoding_for_modifier(phantom), None);
        assert!(ui_numeric_policy_for_modifier(phantom).is_none());
    }

    // 2. `CallableRole::ContentBuilder` constructors vs leaf constructors (0.5.0 clean-slate).
    for builder in [
        "box",
        "column",
        "row",
        "grid",
        "scroll",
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
    //    0.5.0 `Length` / `DimensionConstraints` bounds.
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
    let length_enum = ui_bundle
        .enums
        .values()
        .find(|e| e.public_name == "Length")
        .expect("Length enum");
    assert!(length_enum.variant("fit").is_some());
    assert!(length_enum.variant("fill").is_some());
    assert!(length_enum.variant("px").is_some());
    assert!(length_enum.variant("pct").is_some());
    assert!(length_enum.variant("vw").is_some());
    assert!(length_enum.variant("vh").is_some());

    let size_inv = ui_bundle
        .invocation(&CallableKey::method(ScriptDomain::Ui, "UiNode", "size"))
        .expect("UiNode::size schema");
    let size_w = &size_inv.overloads[0].projections[0].property;
    assert_eq!(
        size_w.subtype,
        hiraku_schema::PropertySubType::Dimension(hiraku_schema::DimensionConstraints::size())
    );
    let pos_inv = ui_bundle
        .invocation(&CallableKey::method(ScriptDomain::Ui, "UiNode", "position"))
        .expect("UiNode::position schema");
    let pos_x = &pos_inv.overloads[0].projections[0].property;
    assert_eq!(
        pos_x.subtype,
        hiraku_schema::PropertySubType::Dimension(hiraku_schema::DimensionConstraints::position())
    );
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
    let initial_hks = "global fn view() -> UiNode {\n    box {\n        button { text(\"Go\") }.size(.pct(50), 20).padding(16).opacity(0.850)\n    }\n}\n";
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
    let dim_root = collect_descendants(app.world(), size_row)
        .into_iter()
        .find(|&e| app.world().get::<hiraku_petals::PetalsDimensionParts>(e).is_some())
        .expect("mounted .size(.pct(50), 20) Width PetalsDimensionInput");
    let dim_parts = *app
        .world()
        .get::<hiraku_petals::PetalsDimensionParts>(dim_root)
        .unwrap();
    assert_eq!(
        app.world()
            .get::<ScalarInputConfig>(dim_parts.scalar.root)
            .unwrap()
            .hard_min,
        Some(0.0)
    );
    app.world_mut().trigger(hiraku_petals::DimensionValueChange {
        entity: dim_root,
        unit: hiraku_petals::PetalsDimensionUnit::Pct,
        value: Some(-25.0),
        formatted_number: "-25".into(),
        committed: true,
    });
    app.world_mut().flush();
    assert_eq!(
        app.world().resource::<EditorProject>().documents["ui/bounds.hks"].source,
        initial_hks,
        "negative UI size dimension must be rejected without mutating `.hks` source!"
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
    // Hiraku 0.5.0 converged `button` to a single zero-overload signature
    // `button(value: Any? = null, content: () -> Unit) -> UiNode`.
    // Verify single-overload schema parity, stale token rejection on `AddModifier`, and clean
    // lossless `.padding` editing on `button() { text("Save") }.padding(12)`.
    let initial_empty_parens =
        "global fn view() -> UiNode {\n    box {\n        button() { text(\"Save\") }.padding(12)\n    }\n}\n";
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

    // Single canonical overload in 0.5.0.
    {
        let sess = &app.world().resource::<UiEditorInspectorSession>().session;
        let inv = sess
            .resolve_invocation_schema(&CallableKey::global(ScriptDomain::Ui, "button"))
            .expect("button schema");
        assert_eq!(inv.overloads.len(), 1, "0.5.0 button must have a single canonical signature");
    }

    // Stale/zero `InteractionToken::default()` MUST be rejected for AddModifier!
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

    // Valid AddModifier succeeds and bumps generation, retiring `valid_token`.
    app.world_mut().trigger(UniversalAddModifierRequested {
        entity: event_target,
        target_address: target_address.clone(),
        method_name: "opacity".into(),
        token: valid_token,
    });
    app.world_mut().flush();
    let after_add = app.world().resource::<EditorProject>().documents["ui/overload.hks"]
        .source
        .clone();
    assert!(after_add.contains(".opacity("), "expected .opacity added: {after_add}");
    assert!(
        hiraku_engine::authoring::check_ui_source("ui/overload.hks", &after_add).is_empty(),
        "button() with added modifier must compile cleanly:\n{after_add}"
    );

    // Delayed event carrying retired `valid_token` MUST be rejected!
    app.world_mut().trigger(UniversalAddModifierRequested {
        entity: event_target,
        target_address,
        method_name: "clip".into(),
        token: valid_token,
    });
    app.world_mut().flush();
    assert_eq!(
        app.world().resource::<EditorProject>().documents["ui/overload.hks"].source,
        after_add,
        "retired InteractionToken must be rejected without mutating source"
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
    box {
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
    let driven_image_hks = "global fn view(currentTexture: String) -> UiNode {\n    box {\n        image(currentTexture).padding(16)\n    }\n}\n";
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
    let driven_btn_hks = "fn resolveTexture() -> String { \"ui/a\" }\nglobal fn view() -> UiNode {\n    box {\n        button { text(\"Play\") }.buttonImage(resolveTexture())\n    }\n}\n";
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
    let lit_two_imgs_hks = "global fn view() -> UiNode {\n    box {\n        image(\"ui/first\").opacity(0.8)\n        image(\"ui/second\")\n    }\n}\n";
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

    // 5. `button(/* keep */ 0,) { text("Save") }` parses cleanly under 0.5.0 single-sig `button`!
    let trailing_comma_hks =
        "global fn view() -> UiNode {\n    box {\n        button(/* keep */ 0,) { text(\"Save\") }\n    }\n}\n";
    let (app_tc, _insp_tc) = setup_ui_inspector_test_app(
        "ui/trailing_comma_btn.hks",
        trailing_comma_hks,
        |n| n.callee_name == "button",
    );
    assert!(
        hiraku_engine::authoring::check_ui_source(
            "ui/trailing_comma_btn.hks",
            &app_tc.world().resource::<EditorProject>().documents["ui/trailing_comma_btn.hks"].source
        )
        .is_empty()
    );
}

#[test]
fn p1_14_grid_drag_reorder_excludes_self_and_evaluates_pre_drag_sibling_slots() {
    let grid_src = r#"global fn view() -> UiNode {
    box {
        grid(2) {
            box {}.size(200, 100)
            box {}.size(200, 100)
            box {}.size(200, 100)
            box {}.size(200, 100)
        }.width(420).gap(20)
    }
}
"#;
    let snapshot = parse_ui_document(grid_src, (1920, 1080));
    let grid = snapshot
        .nodes
        .iter()
        .find(|n| n.kind == crate::model::ui_document::UiWidgetKind::Grid)
        .expect("grid node");
    assert_eq!(grid.children.len(), 4);
    let item0_id = grid.children[0];
    let item3_rect = snapshot.node(grid.children[3]).unwrap().resolved_rect;
    let item0_rect = snapshot.node(item0_id).unwrap().resolved_rect;

    // Dragging item 0 onto item 3's cell must select target index 3 (NOT itself at index 0!).
    let target = super::canvas_gestures::compute_flow_drop_sibling_index(
        &snapshot,
        item0_id,
        item3_rect,
    );
    assert_eq!(target, Some(3), "expected grid drop onto cell 3, got {target:?}");

    // Tiny nudge inside item 0's own cell must return None (no-op).
    let tiny_nudge = [item0_rect[0] + 4.0, item0_rect[1] + 4.0, item0_rect[2], item0_rect[3]];
    let noop = super::canvas_gestures::compute_flow_drop_sibling_index(
        &snapshot,
        item0_id,
        tiny_nudge,
    );
    assert_eq!(noop, None, "tiny nudge inside original cell must be a no-op");
}

#[test]
fn r2_p0_1_active_drag_cancels_when_source_changes_underneath() {
    use super::state::{ActiveUiDrag, UiDragKind, quick_hash};
    use crate::layout::WorkbenchWorkspaceTab;
    use crate::ui::multi_window::MultiWindowManager;
    use crate::ui::start_screen::AppViewMode;

    let initial_src = r#"global fn view() -> UiNode {
    box {
        grid(2) {
            box {}.size(100, 100)
            button { text("Two") }.size(100, 100)
        }.width(220).gap(20)
    }
}
"#;
    let undone_src = r#"// Undone edit changed offsets
global fn view() -> UiNode {
    box {
        grid(2) {
            button { text("Two") }.size(100, 100)
            box {}.size(100, 100)
        }.width(220).gap(20)
    }
}
"#;
    let mut app = App::new();
    let mut project = EditorProject::load_embedded_demo();
    project.documents.insert(
        "ui/drag_cancel.hks".into(),
        crate::model::project::ScriptDocument::from_source(
            "ui/drag_cancel.hks".into(),
            initial_src.into(),
            false,
        ),
    );
    let doc_gen = project.documents["ui/drag_cancel.hks"].source_generation;
    let snapshot = parse_ui_document(initial_src, (1920, 1080));
    let grid = snapshot
        .nodes
        .iter()
        .find(|n| n.kind == crate::model::ui_document::UiWidgetKind::Grid)
        .unwrap();
    let item0 = snapshot.node(grid.children[0]).unwrap().clone();

    let mut ui_state = UiEditorState::default();
    ui_state.active_doc = Some("ui/drag_cancel.hks".into());
    ui_state.active_entry = Some("view".into());
    ui_state.model = snapshot.clone();
    ui_state.drag = Some(ActiveUiDrag {
        doc_path: "ui/drag_cancel.hks".into(),
        source_generation: doc_gen,
        source_hash: quick_hash(initial_src),
        widget_id: item0.id,
        kind: UiDragKind::Move,
        is_flow_child: true,
        entry_name: Some("view".into()),
        callee_name: item0.callee_name.clone(),
        invocation_span: item0.invocation_span.clone(),
        weighted_axis: None,
        layout_snapshot: snapshot,
        start_cursor: Vec2::ZERO,
        start_rect: item0.resolved_rect,
        current_rect: [
            item0.resolved_rect[0] + 120.0,
            item0.resolved_rect[1],
            item0.resolved_rect[2],
            item0.resolved_rect[3],
        ],
    });

    // Simulate undo/external edit mutating the document while the drag is active!
    project.update_raw_source("ui/drag_cancel.hks", undone_src.into());

    app.insert_resource(AppViewMode::Workbench)
        .insert_resource(WorkbenchWorkspaceTab::Ui)
        .insert_resource(MultiWindowManager::default())
        .insert_resource(project)
        .insert_resource(ui_state)
        .add_systems(Update, super::state::sync_ui_editor_model);
    app.update();

    let state = app.world().resource::<UiEditorState>();
    assert!(
        state.drag.is_none(),
        "sync_ui_editor_model must cancel in-flight drag immediately when source generation/hash changes"
    );
    assert_eq!(
        app.world().resource::<EditorProject>().documents["ui/drag_cancel.hks"].source,
        undone_src,
        "undone source must remain completely intact"
    );
}

#[test]
fn r2_p1_8_and_r2_p2_10_open_ui_and_close_presets_emit_valid_v05_hks() {
    let mut index = AuthoringIndex::default();
    index.upsert_document(
        "ui/dialogue.hks",
        "global fn view() -> UiNode { box {} }\n",
        1,
    );
    index.upsert_document(
        "ui/settings.hks",
        "@:context(modal: Modal<Unit, Unit>)\nglobal fn view() -> UiNode { box {} }\n",
        1,
    );
    index.upsert_document(
        "ui/confirm.hks",
        "@:context(close: Modal<String, Bool>)\nglobal fn view() -> UiNode { box {} }\n",
        1,
    );
    let project = EditorProject::load_embedded_demo();

    // 1. Default Open UI action from `ui/menu.hks` picks a modal screen with 2 args (never 1-arg or `.role`).
    let default_act = super::actions::default_open_ui_action(&project, &index, "ui/menu.hks");
    let default_hks = render_ui_callback_action(&default_act);
    assert!(
        default_hks == "ui.open(@settings.view, ())"
            || default_hks == "ui.openRole(roles.settings, ())",
        "unexpected default Open UI HKS: {default_hks}"
    );

    // 2. When no other modal exists, fallback is `ui.openRole(roles.settings, ())` (never `ui.open(.settings)`).
    let mut empty_index = AuthoringIndex::default();
    empty_index.upsert_document(
        "ui/dialogue.hks",
        "global fn view() -> UiNode { box {} }\n",
        1,
    );
    let fallback = super::actions::default_open_ui_action(&project, &empty_index, "ui/menu.hks");
    assert_eq!(
        render_ui_callback_action(&fallback),
        "ui.openRole(roles.settings, ())"
    );

    // 3. Quick picks exclude non-modal `dialogue.hks`, include modal components with 2 args,
    //    and emit `ui.openRole(roles.<role>, ())` for built-in roles.
    let picks = super::actions::build_open_ui_quick_picks(
        &index,
        "ui/menu.hks",
        &ValueExpr::unit(),
        false,
    );
    assert!(
        !picks.iter().any(|p| p.value.contains("dialogue")),
        "non-modal dialogue screen must not appear in Open UI quick picks: {picks:?}"
    );
    assert!(
        picks.iter().any(|p| p.value == "ui.open(@settings.view, ())"),
        "expected 2-arg ui.open for Unit modal: {picks:?}"
    );
    assert!(
        picks.iter().any(|p| p.value == "ui.open(@confirm.view, \"\")"),
        "expected 2-arg ui.open with typed props for String modal: {picks:?}"
    );
    assert!(
        picks.iter().any(|p| p.value == "ui.openRole(roles.history, ())"),
        "expected typed ui.openRole(roles.history, ()): {picks:?}"
    );
    assert!(
        !picks.iter().any(|p| p.value.contains("ui.open(.")),
        "must NEVER emit obsolete ui.open(.role): {picks:?}"
    );

    // 4. R2-P2-10: Close presets preserve custom modal context name `close` and filter by result type!
    let confirm_model = parse_ui_document(
        "@:context(close: Modal<String, Bool>)\nglobal fn view() -> UiNode { box {} }\n",
        (1920, 1080),
    );
    let confirm_entry = confirm_model.outline.active_entry();
    let confirm_picks = super::actions::build_close_modal_quick_picks(confirm_entry);
    assert!(
        confirm_picks.iter().any(|p| p.value == "close.close(true)")
            && confirm_picks.iter().any(|p| p.value == "close.close(false)"),
        "Bool modal with context `close` must preserve `close` ident: {confirm_picks:?}"
    );
    assert!(
        !confirm_picks.iter().any(|p| p.value.contains("close(())")),
        "Bool modal must NOT offer Unit close(()) preset: {confirm_picks:?}"
    );

    let unit_close_model = parse_ui_document(
        "@:context(close: Modal<Unit, Unit>)\nglobal fn view() -> UiNode { box {} }\n",
        (1920, 1080),
    );
    let unit_entry = unit_close_model.outline.active_entry();
    let unit_picks = super::actions::build_close_modal_quick_picks(unit_entry);
    assert_eq!(unit_picks.len(), 1);
    assert_eq!(unit_picks[0].value, "close.close(())");

    // Trailing-block presets (`onBack`, `onShortcut`, `after`):
    let on_back_unit = super::modifiers::build_trailing_block_presets("onBack", Some("close"), Some("Unit"));
    assert!(
        on_back_unit.iter().any(|(_, v)| v == "{ close.close(()) }"),
        "Unit modal onBack must preserve custom `close` ident: {on_back_unit:?}"
    );
    let on_back_bool = super::modifiers::build_trailing_block_presets("onBack", Some("close"), Some("Bool"));
    assert!(
        !on_back_bool.iter().any(|(_, v)| v.contains(".close(())")),
        "Bool modal onBack must omit invalid Unit close(()) preset: {on_back_bool:?}"
    );
}

#[test]
fn r2_p2_7_live_preview_environment_propagates_project_design_size_safe_area_and_image_sizes() {
    let mut project = EditorProject::load_embedded_demo();
    project.canvas_size = (1280, 720);
    let mut state = UiEditorState::default();
    state.preview_viewport_size = Some((1200, 900));
    state.preview_safe_area_insets = [24.0, 12.0, 16.0, 8.0];

    let src = r#"global fn view() -> UiNode {
    box {
        box {}.size(100, 40)
    }.viewport(.design).safeArea()
}
"#;
    let env = state.build_preview_environment(&project, src);
    assert_eq!(env.canvas_size, (1200, 900));
    assert_eq!(env.design_size, (1280, 720));
    assert_eq!(env.safe_area_insets, [24.0, 12.0, 16.0, 8.0]);

    let model = crate::model::ui_document::parse_ui_document_entry_with_env(src, &env, None);
    let child = model.nodes.iter().find(|n| n.depth == 1).unwrap();
    assert!((child.resolved_rect[0] - 8.0).abs() < 1.0, "left safe area inset: {:?}", child.resolved_rect);
    assert!((child.resolved_rect[1] - 24.0).abs() < 1.0, "top safe area inset: {:?}", child.resolved_rect);

    // Also verify real on-disk image dimensions flow through `build_preview_environment` into layout!
    let tmp = std::env::temp_dir().join(format!(
        "hiraku_r2_p2_7_img_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(tmp.join("textures")).unwrap();
    let img = image::RgbaImage::new(320, 80);
    img.save(tmp.join("textures/banner.png")).unwrap();
    std::fs::write(
        tmp.join("textures/banner.texture.hson"),
        ".{ name: \"banner\", image: \"banner.png\" }\n",
    )
    .unwrap();
    std::fs::write(
        tmp.join("settings.hson"),
        ".{ canvasSize: [1280, 720], paths: .{ textures: \"textures\" } }\n",
    )
    .unwrap();
    let mut disk_proj = EditorProject::load_embedded_demo();
    disk_proj.root = tmp.clone();
    disk_proj.canvas_size = (1280, 720);
    let mut img_state = UiEditorState::default();
    let img_src = "global fn view() -> UiNode {\n    box {\n        image(\"banner\")\n    }\n}\n";
    let img_env = img_state.build_preview_environment(&disk_proj, img_src);
    assert_eq!(
        img_env.image_sizes.get("banner").copied(),
        Some(Vec2::new(320.0, 80.0)),
        "live preview env must resolve real on-disk texture dimensions: {:?}",
        img_env.image_sizes
    );
    let img_model = crate::model::ui_document::parse_ui_document_entry_with_env(img_src, &img_env, None);
    let img_node = img_model
        .nodes
        .iter()
        .find(|n| n.kind == crate::model::ui_document::UiWidgetKind::Image)
        .unwrap();
    assert!((img_node.resolved_rect[2] - 320.0).abs() < 1.0, "{:?}", img_node.resolved_rect);
    assert!((img_node.resolved_rect[3] - 80.0).abs() < 1.0, "{:?}", img_node.resolved_rect);
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn r2_p2_9_allow_overlay_serializes_unquoted_function_ref_and_rejects_quoted_strings() {
    use crate::model::universal_inspector::{
        DocumentId, LeafWrite, PropertyAddress, PropertyPath, PropertySession, ReadValue, TargetId,
    };
    use hiraku_schema::{CallableKey, CatalogDomain, PropertyLiteral, PropertySchema, PropertySubType, ScriptDomain, ValueDomain};

    let overlay_src = "@:context(modal: Modal<Unit, Unit>)\nglobal fn view() -> UiNode {\n    box { text(\"HUD\") }\n}\n";
    let screen_src = "@:context(modal: Modal<Unit, Unit>)\nglobal fn view() -> UiNode {\n    box {\n        text(\"Main\")\n    }.allowOverlay(@ui.overlay.view)\n}\n";

    let mut project = EditorProject::load_embedded_demo();
    project.documents.insert(
        "ui/overlay.hks".into(),
        crate::model::project::ScriptDocument::from_source("ui/overlay.hks".into(), overlay_src.into(), false),
    );
    project.documents.insert(
        "ui/main_modal.hks".into(),
        crate::model::project::ScriptDocument::from_source("ui/main_modal.hks".into(), screen_src.into(), false),
    );

    let model = parse_ui_document(screen_src, (1920, 1080));
    let root = &model.nodes[0];
    let mut session = PropertySession::new();
    session.register_schema_bundle(crate::model::ui_document::ui_universal_schema_bundle().clone());

    let mut prop_schema = PropertySchema::new("component", ValueDomain::String);
    prop_schema.subtype = PropertySubType::CatalogSymbol(CatalogDomain::UiComponent);
    let addr = PropertyAddress::new(
        DocumentId::new("ui/main_modal.hks"),
        TargetId::hks_invocation(
            CallableKey::global(ScriptDomain::Ui, "box"),
            root.invocation_span.clone(),
        ),
        PropertyPath::modifier("allowOverlay"),
    );

    // 1. Reading existing `.allowOverlay(@ui.overlay.view)` yields Literal("@ui.overlay.view") (NOT Driven!).
    let snap = session.read(&project, &addr, &prop_schema);
    assert!(
        matches!(
            &snap.value,
            ReadValue::Literal {
                value: PropertyLiteral::String(s),
                ..
            } if s == "@ui.overlay.view"
        ),
        "expected unquoted function ref readback, got {:?}",
        snap.value
    );

    // 2. Writing `@root.ui.overlay.view` emits UNQUOTED `.allowOverlay(@root.ui.overlay.view)`!
    session
        .commit(
            &mut project,
            &addr,
            &prop_schema,
            LeafWrite::SetLiteral(PropertyLiteral::String("@root.ui.overlay.view".into())),
            None,
            None,
        )
        .expect("commit @root.ui.overlay.view");
    let updated = project.documents["ui/main_modal.hks"].source.clone();
    assert!(
        updated.contains(".allowOverlay(@root.ui.overlay.view)"),
        "must emit unquoted function ref:\n{updated}"
    );
    assert!(
        !updated.contains("\"@root.ui.overlay.view\""),
        "must NEVER quote UI component ref:\n{updated}"
    );
    let diags = hiraku_engine::authoring::check_ui_entry_source(
        "ui/main_modal.hks",
        &[
            hiraku_script::ScriptSource {
                path: "ui/overlay.hks".into(),
                namespace: None,
                source: overlay_src.into(),
            },
            hiraku_script::ScriptSource {
                path: "ui/main_modal.hks".into(),
                namespace: None,
                source: updated,
            },
        ],
    );
    assert!(diags.is_empty(), "allowOverlay(@root.ui.overlay.view) must validate cleanly with engine: {diags:?}");

    // 3. Attempting to write a file path or quoted string literal is REJECTED!
    let bad = session.commit(
        &mut project,
        &addr,
        &prop_schema,
        LeafWrite::SetLiteral(PropertyLiteral::String("ui/overlay.hks".into())),
        None,
        None,
    );
    assert!(bad.is_err(), "file path string must be rejected for UiComponent target");
}

#[test]
fn t5_t6_t10_t11_ui_editor_texture_cache_invalidation_color_format_and_premul_downsample() {
    use bevy::render::render_resource::TextureFormat;

    let tmp = std::env::temp_dir().join(format!(
        "hiraku_ui_t6_t10_t11_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(tmp.join("textures")).unwrap();
    std::fs::write(
        tmp.join("settings.hson"),
        ".{ canvasSize: [1280, 720], paths: .{ textures: \"textures\" } }\n",
    )
    .unwrap();

    // Linear mask texture declared with a custom name differing from filename.
    image::RgbaImage::from_pixel(16, 16, image::Rgba([128, 128, 128, 255]))
        .save(tmp.join("textures/raw_mask.png"))
        .unwrap();
    std::fs::write(
        tmp.join("textures/mask_file.texture.hson"),
        ".{ name: \"ui/linear_mask\", textureType: \"mask\", colorSpace: \"linear\", image: \"raw_mask.png\" }\n",
    )
    .unwrap();

    // Oversized 2048x8 white-to-transparent edge texture for T11 premultiplied linear downsampling.
    let mut big = image::RgbaImage::new(2048, 8);
    for y in 0..8 {
        for x in 0..2048 {
            let px = if x < 1024 {
                [255, 255, 255, 255]
            } else {
                [0, 0, 0, 0]
            };
            big.put_pixel(x, y, image::Rgba(px));
        }
    }
    big.save(tmp.join("textures/edge_banner.png")).unwrap();
    std::fs::write(
        tmp.join("textures/edge_banner.texture.hson"),
        ".{ name: \"ui/edge_banner\", image: \"edge_banner.png\" }\n",
    )
    .unwrap();

    let mut project = EditorProject::load_embedded_demo();
    project.root = tmp.clone();
    project.canvas_size = (1280, 720);
    project.assets_revision = 1;

    let mut state = UiEditorState::default();
    let mut images = Assets::<bevy::image::Image>::default();

    // 1. T6: Failed lookup for missing texture is cached as None, then recovers after assets_revision bump!
    let src_missing = "global fn view() -> UiNode { box { image(\"ui/late_icon\") } }\n";
    let env0 = state.build_preview_environment(&project, src_missing);
    assert!(env0.image_sizes.get("ui/late_icon").is_none());
    assert!(state.resolve_texture_handle("ui/late_icon", &project, &mut images).is_none());

    // Now create `ui/late_icon` on disk (40x20) and bump `assets_revision`.
    image::RgbaImage::from_pixel(40, 20, image::Rgba([20, 200, 40, 255]))
        .save(tmp.join("textures/late_icon.png"))
        .unwrap();
    std::fs::write(
        tmp.join("textures/late_icon.texture.hson"),
        ".{ name: \"ui/late_icon\", image: \"late_icon.png\" }\n",
    )
    .unwrap();
    project.assets_revision = 2;

    let env1 = state.build_preview_environment(&project, src_missing);
    assert_eq!(env1.image_sizes.get("ui/late_icon").copied(), Some(Vec2::new(40.0, 20.0)));
    let h1 = state
        .resolve_texture_handle("ui/late_icon", &project, &mut images)
        .expect("failed lookup must clear on assets_revision change");
    assert_eq!(images.get(&h1).unwrap().size(), UVec2::new(40, 20));

    // Same-path replacement (40x20 -> 64x32) with assets_revision bump updates both measurement and image!
    image::RgbaImage::from_pixel(64, 32, image::Rgba([200, 20, 20, 255]))
        .save(tmp.join("textures/late_icon.png"))
        .unwrap();
    project.assets_revision = 3;
    let env2 = state.build_preview_environment(&project, src_missing);
    assert_eq!(env2.image_sizes.get("ui/late_icon").copied(), Some(Vec2::new(64.0, 32.0)));
    let h2 = state
        .resolve_texture_handle("ui/late_icon", &project, &mut images)
        .expect("same-path edit re-decodes");
    assert_eq!(images.get(&h2).unwrap().size(), UVec2::new(64, 32));

    // 2. T10: Linear mask texture produces TextureFormat::Rgba8Unorm (not Rgba8UnormSrgb).
    let mask_h = state
        .resolve_texture_handle("ui/linear_mask", &project, &mut images)
        .expect("linear mask resolves");
    let mask_img = images.get(&mask_h).unwrap();
    assert_eq!(mask_img.texture_descriptor.format, TextureFormat::Rgba8Unorm);

    // 3. T11: Oversized sRGB edge texture downsamples to <= 1024px with premultiplied linear filter
    // (pure white RGB on semi-transparent boundary pixels, zero dark fringes!).
    let banner_h = state
        .resolve_texture_handle("ui/edge_banner", &project, &mut images)
        .expect("edge banner resolves");
    let banner_img = images.get(&banner_h).unwrap();
    assert_eq!(banner_img.texture_descriptor.format, TextureFormat::Rgba8UnormSrgb);
    assert!(banner_img.width() <= super::MAX_UI_PREVIEW_TEXTURE_DIM);
    assert!(banner_img.height() <= super::MAX_UI_PREVIEW_TEXTURE_DIM);
    let bdata = banner_img.data.as_ref().unwrap();
    // Every pixel with non-zero alpha must remain pure white (no dark straight-alpha fringe!).
    for px in bdata.chunks_exact(4) {
        if px[3] > 0 {
            assert!(
                px[0] >= 250 && px[1] >= 250 && px[2] >= 250,
                "premultiplied linear downsample must not produce dark edge fringe: {px:?}"
            );
        }
    }

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn n2_image_free_ui_document_stabilizes_after_one_sync_without_per_frame_rebuild() {
    let project = EditorProject::load_embedded_demo();
    let mut state = UiEditorState::default();
    let src = "global fn view() -> UiNode {\n    box {\n        text(\"No images here\")\n    }\n}\n";

    // First sync initializes `synced_project_root` while keeping `catalog_root == None` (lazy).
    let first_changed = state.sync_asset_caches(&project);
    assert!(first_changed, "initial sync must detect project root setup");
    let env = state.build_preview_environment(&project, src);
    assert!(env.image_sizes.is_empty());
    assert!(
        state.catalog_root.is_none(),
        "image-free doc must not eagerly load texture catalog"
    );

    // Subsequent frames must NOT re-trigger invalidation or rebuilds!
    for frame in 0..5 {
        assert!(
            !state.sync_asset_caches(&project),
            "image-free UI doc must stay stable on frame {frame} without per-frame invalidation"
        );
    }
}

#[test]
fn t6_ui_editor_detects_same_path_edit_redirect_edit_and_missing_then_created_without_revision_bump() {
    let tmp = std::env::temp_dir().join(format!(
        "hiraku_ui_t6_fresh_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let outside = std::env::temp_dir().join(format!(
        "hiraku_ui_t6_redir_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    let _ = std::fs::remove_dir_all(&outside);
    std::fs::create_dir_all(tmp.join("textures")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(
        tmp.join("settings.hson"),
        ".{ canvasSize: [1280, 720], paths: .{ textures: \"textures\" } }\n",
    )
    .unwrap();

    let mut project = EditorProject::load_embedded_demo();
    project.root = tmp.clone();
    project.canvas_size = (1280, 720);
    project.assets_revision = 1;

    let mut state = UiEditorState::default();
    let mut images = Assets::<bevy::image::Image>::default();
    let src = "global fn view() -> UiNode { box { image(\"ui/live_icon\") } }\n";

    // 1. Missing-then-created asset recovers WITHOUT bumping project.assets_revision!
    assert!(state.resolve_texture_handle("ui/live_icon", &project, &mut images).is_none());
    let env0 = state.build_preview_environment(&project, src);
    assert!(env0.image_sizes.get("ui/live_icon").is_none());

    image::RgbaImage::from_pixel(24, 12, image::Rgba([20, 180, 60, 255]))
        .save(tmp.join("textures/live_icon.png"))
        .unwrap();
    std::fs::write(
        tmp.join("textures/live_icon.texture.hson"),
        ".{ name: \"ui/live_icon\", image: \"live_icon.png\" }\n",
    )
    .unwrap();
    // Do NOT bump project.assets_revision!
    let env1 = state.build_preview_environment(&project, src);
    assert_eq!(env1.image_sizes.get("ui/live_icon").copied(), Some(Vec2::new(24.0, 12.0)));
    let h1 = state
        .resolve_texture_handle("ui/live_icon", &project, &mut images)
        .expect("missing-then-created asset must invalidate cached None without revision bump");
    assert_eq!(images.get(&h1).unwrap().size(), UVec2::new(24, 12));

    // 2. Same-path disk edit updates dimensions and image WITHOUT bumping assets_revision!
    image::RgbaImage::from_pixel(48, 32, image::Rgba([220, 40, 40, 255]))
        .save(tmp.join("textures/live_icon.png"))
        .unwrap();
    let env2 = state.build_preview_environment(&project, src);
    assert_eq!(env2.image_sizes.get("ui/live_icon").copied(), Some(Vec2::new(48.0, 32.0)));
    let h2 = state
        .resolve_texture_handle("ui/live_icon", &project, &mut images)
        .expect("same-path disk edit refreshes handle without revision bump");
    assert_eq!(images.get(&h2).unwrap().size(), UVec2::new(48, 32));

    // 3. Redirect-target edit refreshes image WITHOUT changing overlay map or assets_revision!
    let redir = outside.join("redir_icon.png");
    image::RgbaImage::from_pixel(16, 16, image::Rgba([10, 10, 240, 255]))
        .save(&redir)
        .unwrap();
    project
        .psd_overlay
        .redirect_file("textures/live_icon.png", redir.clone());
    let h3 = state
        .resolve_texture_handle("ui/live_icon", &project, &mut images)
        .expect("redirect resolves");
    assert_eq!(images.get(&h3).unwrap().size(), UVec2::new(16, 16));

    image::RgbaImage::from_pixel(32, 20, image::Rgba([240, 200, 10, 255]))
        .save(&redir)
        .unwrap();
    let h4 = state
        .resolve_texture_handle("ui/live_icon", &project, &mut images)
        .expect("redirect target edit invalidates stale cache automatically");
    assert_eq!(images.get(&h4).unwrap().size(), UVec2::new(32, 20));

    let _ = std::fs::remove_dir_all(&tmp);
    let _ = std::fs::remove_dir_all(&outside);
}

#[test]
fn t10_ui_preview_honors_project_blend_space_matching_runtime_color_ui_math() {
    use super::state::UiCanvasCompositor;
    use hiraku_engine::BlendSpace;

    let tmp = std::env::temp_dir().join(format!(
        "hiraku_ui_t10_blend_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(tmp.join("textures")).unwrap();
    std::fs::write(
        tmp.join("settings.hson"),
        ".{ canvasSize: [1280, 720], texturesDir: \"textures\" }\n",
    )
    .unwrap();

    // 3x1 PNG:
    // - pixel 0: opaque gray [128, 128, 128, 255]
    // - pixel 1: ~50% alpha gray [128, 128, 128, 128]
    // - pixel 2: ~50% alpha black [0, 0, 0, 128]
    let mut img = image::RgbaImage::new(3, 1);
    img.put_pixel(0, 0, image::Rgba([128, 128, 128, 255]));
    img.put_pixel(1, 0, image::Rgba([128, 128, 128, 128]));
    img.put_pixel(2, 0, image::Rgba([0, 0, 0, 128]));
    img.save(tmp.join("textures/gray.png")).unwrap();
    std::fs::write(
        tmp.join("textures/gray.texture.hson"),
        ".{ name: \"ui/gray\", image: \"gray.png\" }\n",
    )
    .unwrap();

    let mut project = EditorProject::load_embedded_demo();
    project.root = tmp.clone();
    let mut state = UiEditorState::default();
    let mut images = Assets::<bevy::image::Image>::default();

    let decoded = state
        .resolve_decoded_texture("ui/gray", &project, &mut images)
        .expect("resolve decoded texture");

    // 1. Over BLACK [0, 0, 0] destination:
    // - Linear: opaque=128, 50% gray over black ≈ 92
    // - Srgb:   opaque=128, 50% gray over black == 64
    let mut comp_lin_black = UiCanvasCompositor::new(3, 1, [0.0, 0.0, 0.0], BlendSpace::Linear);
    comp_lin_black.draw_image([0.0, 0.0, 3.0, 1.0], &decoded, [1.0, 1.0, 1.0, 1.0]);
    let lin_black = comp_lin_black.finish_rgba8();
    assert_eq!(lin_black[0], 128);
    assert_eq!(lin_black[3], 255);
    assert!(
        (lin_black[4] as i32 - 92).abs() <= 1,
        "Linear 50% gray over black must be ~92, got {}",
        lin_black[4]
    );

    let mut comp_srgb_black = UiCanvasCompositor::new(3, 1, [0.0, 0.0, 0.0], BlendSpace::Srgb);
    comp_srgb_black.draw_image([0.0, 0.0, 3.0, 1.0], &decoded, [1.0, 1.0, 1.0, 1.0]);
    let srgb_black = comp_srgb_black.finish_rgba8();
    assert_eq!(srgb_black[0], 128);
    assert_eq!(srgb_black[3], 255);
    assert_eq!(srgb_black[4], 64);

    // 2. Over WHITE [255, 255, 255] destination (T10 critical regression!):
    // - 50%-alpha black [0, 0, 0, 128] over white:
    //   - BlendSpace::Linear: ~187..188
    //   - BlendSpace::Srgb:   ~127..128 (NOT ~188!)
    let mut comp_lin_white = UiCanvasCompositor::new(3, 1, [1.0, 1.0, 1.0], BlendSpace::Linear);
    comp_lin_white.draw_image([0.0, 0.0, 3.0, 1.0], &decoded, [1.0, 1.0, 1.0, 1.0]);
    let lin_white = comp_lin_white.finish_rgba8();
    assert!(
        (lin_white[8] as i32 - 188).abs() <= 1,
        "Linear 50% black over white must be ~188, got {}",
        lin_white[8]
    );

    let mut comp_srgb_white = UiCanvasCompositor::new(3, 1, [1.0, 1.0, 1.0], BlendSpace::Srgb);
    comp_srgb_white.draw_image([0.0, 0.0, 3.0, 1.0], &decoded, [1.0, 1.0, 1.0, 1.0]);
    let srgb_white = comp_srgb_white.finish_rgba8();
    assert!(
        (srgb_white[8] as i32 - 128).abs() <= 1,
        "Srgb 50% black over white must be ~128, got {}",
        srgb_white[8]
    );

    // 3. Solid surface fill_rect: 50% black over white box -> 188 (Linear) vs 128 (Srgb).
    let mut fill_lin = UiCanvasCompositor::new(2, 2, [0.0, 0.0, 0.0], BlendSpace::Linear);
    fill_lin.fill_rect([0.0, 0.0, 2.0, 2.0], [1.0, 1.0, 1.0, 1.0]);
    fill_lin.fill_rect([0.0, 0.0, 2.0, 2.0], [0.0, 0.0, 0.0, 0.5]);
    assert_eq!(fill_lin.finish_rgba8()[0], 188);

    let mut fill_srgb = UiCanvasCompositor::new(2, 2, [0.0, 0.0, 0.0], BlendSpace::Srgb);
    fill_srgb.fill_rect([0.0, 0.0, 2.0, 2.0], [1.0, 1.0, 1.0, 1.0]);
    fill_srgb.fill_rect([0.0, 0.0, 2.0, 2.0], [0.0, 0.0, 0.0, 0.5]);
    assert_eq!(fill_srgb.finish_rgba8()[0], 128);

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn t6_ui_preview_invalidates_inplace_alias_edits_and_custom_textures_dir_subdirs() {
    let tmp = std::env::temp_dir().join(format!(
        "hiraku_ui_t6_alias_custom_dir_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(tmp.join("custom_art/nested")).unwrap();
    std::fs::write(
        tmp.join("settings.hson"),
        ".{ canvasSize: [1280, 720], texturesDir: \"custom_art\" }\n",
    )
    .unwrap();
    image::RgbaImage::from_pixel(16, 16, image::Rgba([255, 0, 0, 255]))
        .save(tmp.join("custom_art/nested/atlas.png"))
        .unwrap();
    image::RgbaImage::from_pixel(24, 12, image::Rgba([0, 255, 0, 255]))
        .save(tmp.join("custom_art/nested/alt.png"))
        .unwrap();

    // Start with an invalid descriptor inside custom `texturesDir` nested subdirectory.
    std::fs::write(
        tmp.join("custom_art/nested/icon.texture.hson"),
        ".{ broken_syntax\n",
    )
    .unwrap();

    let mut project = EditorProject::load_embedded_demo();
    project.root = tmp.clone();
    project.assets_revision = 1;
    let mut state = UiEditorState::default();
    let mut images = Assets::<bevy::image::Image>::default();

    // 1. Cached missing/failed lookup under custom `texturesDir/nested`.
    assert!(
        state
            .resolve_texture_handle("ui/alias_region", &project, &mut images)
            .is_none()
    );

    // 2. Repair the descriptor in place inside `custom_art/nested/` without touching assets_revision!
    std::fs::write(
        tmp.join("custom_art/nested/icon.texture.hson"),
        ".{ image: \"atlas.png\", regions: .{ \"ui/alias_region\": (0, 0, 8, 8) } }\n",
    )
    .unwrap();
    let h1 = state
        .resolve_texture_handle("ui/alias_region", &project, &mut images)
        .expect("in-place repair in custom texturesDir nested subdir must invalidate cached None");
    assert_eq!(images.get(&h1).unwrap().size(), UVec2::new(8, 8));

    // 3. Edit the single-image alias descriptor's `regions` rect in place (raster file untouched!).
    std::fs::write(
        tmp.join("custom_art/nested/icon.texture.hson"),
        ".{ image: \"atlas.png\", regions: .{ \"ui/alias_region\": (0, 0, 12, 6) } }\n",
    )
    .unwrap();
    let h2 = state
        .resolve_texture_handle("ui/alias_region", &project, &mut images)
        .expect("in-place alias region edit must invalidate cached handle");
    assert_eq!(images.get(&h2).unwrap().size(), UVec2::new(12, 6));

    // 4. Edit the single-image alias descriptor's `image` target in place!
    std::fs::write(
        tmp.join("custom_art/nested/icon.texture.hson"),
        ".{ name: \"ui/alias_region\", image: \"alt.png\" }\n",
    )
    .unwrap();
    let h3 = state
        .resolve_texture_handle("ui/alias_region", &project, &mut images)
        .expect("in-place alias image switch must invalidate cached handle");
    assert_eq!(images.get(&h3).unwrap().size(), UVec2::new(24, 12));

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn t6_editing_settings_hson_textures_dir_invalidates_cached_successful_previews() {
    let tmp = std::env::temp_dir().join(format!(
        "hiraku_ui_t6_settings_textures_dir_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(tmp.join("art_v1")).unwrap();
    std::fs::create_dir_all(tmp.join("art_v2")).unwrap();

    image::RgbaImage::from_pixel(20, 10, image::Rgba([255, 0, 0, 255]))
        .save(tmp.join("art_v1/banner.png"))
        .unwrap();
    std::fs::write(
        tmp.join("art_v1/banner.texture.hson"),
        ".{ name: \"ui/banner\", image: \"banner.png\" }\n",
    )
    .unwrap();

    image::RgbaImage::from_pixel(64, 32, image::Rgba([0, 200, 255, 255]))
        .save(tmp.join("art_v2/banner.png"))
        .unwrap();
    std::fs::write(
        tmp.join("art_v2/banner.texture.hson"),
        ".{ name: \"ui/banner\", image: \"banner.png\" }\n",
    )
    .unwrap();

    std::fs::write(
        tmp.join("settings.hson"),
        ".{ canvasSize: (1280, 720), texturesDir: \"art_v1\" }\n",
    )
    .unwrap();

    let mut project = EditorProject::load_embedded_demo();
    project.psd_overlay = Default::default();
    project.root = tmp.clone();
    project.canvas_size = (1280, 720);
    project.assets_revision = 1;

    let mut state = UiEditorState::default();
    let mut images = Assets::<bevy::image::Image>::default();
    let src = "global fn view() -> UiNode { box { image(\"ui/banner\") } }\n";

    // 1. Successful preview cached from `art_v1` (20x10 red).
    let env1 = state.build_preview_environment(&project, src);
    assert_eq!(
        env1.image_sizes.get("ui/banner").copied(),
        Some(Vec2::new(20.0, 10.0))
    );
    let h1 = state
        .resolve_texture_handle("ui/banner", &project, &mut images)
        .expect("resolve art_v1 banner");
    assert_eq!(images.get(&h1).unwrap().size(), UVec2::new(20, 10));

    // 2. Edit `settings.hson` to switch `texturesDir` to `art_v2` WITHOUT touching `art_v1` files
    //    or bumping `project.assets_revision`: cached successful preview MUST invalidate!
    std::fs::write(
        tmp.join("settings.hson"),
        ".{ canvasSize: (1280, 720), texturesDir: \"art_v2\" }\n",
    )
    .unwrap();

    let env2 = state.build_preview_environment(&project, src);
    assert_eq!(
        env2.image_sizes.get("ui/banner").copied(),
        Some(Vec2::new(64.0, 32.0)),
        "changing texturesDir in settings.hson must invalidate cached preview image sizes"
    );
    let h2 = state
        .resolve_texture_handle("ui/banner", &project, &mut images)
        .expect("resolve art_v2 banner after settings.hson update");
    let img2 = images.get(&h2).unwrap();
    assert_eq!(img2.size(), UVec2::new(64, 32));
    assert_eq!(&img2.data.as_ref().unwrap()[0..4], &[0, 200, 255, 255]);

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn p1_8_ui_preview_preserves_authored_interleaved_paint_order_and_blend_space() {
    use super::components::{
        UiCanvasCompositedLayer, UiCanvasStageRoot, UiCanvasVisualNode, UiCanvasWidgetBox,
    };
    use crate::layout::WorkbenchWorkspaceTab;
    use crate::model::ui_document::parse_ui_document_entry_with_env;
    use crate::ui::multi_window::MultiWindowManager;
    use crate::ui::start_screen::AppViewMode;
    use hiraku_engine::BlendSpace;

    let tmp = std::env::temp_dir().join(format!(
        "hiraku_ui_p1_8_order_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(tmp.join("textures")).unwrap();
    std::fs::write(
        tmp.join("settings.hson"),
        ".{ canvasSize: [200, 100], texturesDir: \"textures\" }\n",
    )
    .unwrap();

    // Create an opaque red image, an opaque blue image, and a 50%-alpha black overlay image.
    image::RgbaImage::from_pixel(80, 60, image::Rgba([220, 30, 40, 255]))
        .save(tmp.join("textures/opaque_red.png"))
        .unwrap();
    std::fs::write(
        tmp.join("textures/opaque_red.texture.hson"),
        ".{ name: \"ui/opaque_red\", image: \"opaque_red.png\" }\n",
    )
    .unwrap();
    image::RgbaImage::from_pixel(80, 60, image::Rgba([30, 90, 230, 255]))
        .save(tmp.join("textures/opaque_blue.png"))
        .unwrap();
    std::fs::write(
        tmp.join("textures/opaque_blue.texture.hson"),
        ".{ name: \"ui/opaque_blue\", image: \"opaque_blue.png\" }\n",
    )
    .unwrap();
    image::RgbaImage::from_pixel(200, 100, image::Rgba([0, 0, 0, 128]))
        .save(tmp.join("textures/dim_half.png"))
        .unwrap();
    std::fs::write(
        tmp.join("textures/dim_half.texture.hson"),
        ".{ name: \"ui/dim_half\", image: \"dim_half.png\" }\n",
    )
    .unwrap();

    #[derive(Debug, PartialEq, Eq)]
    enum StageChildRole {
        CompositedSlice(usize),
        VisualWidget(usize),
        EditorOverlayBox(usize),
    }

    let inspect_stage = |src: &str, blend_space: BlendSpace| {
        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            bevy::asset::AssetPlugin::default(),
            bevy::scene::ScenePlugin,
        ))
        .init_asset::<Font>()
        .init_asset::<bevy::image::Image>();
        let mut project = EditorProject::load_embedded_demo();
        project.root = tmp.clone();
        project.canvas_size = (200, 100);
        project.blend_space = blend_space;
        project.documents.insert(
            "ui/order_test.hks".into(),
            ScriptDocument::from_source("ui/order_test.hks".into(), src.into(), false),
        );

        let mut state = UiEditorState::default();
        state.active_doc = Some("ui/order_test.hks".into());
        state.show_grid = false;
        let env = state.build_preview_environment(&project, src);
        state.model = parse_ui_document_entry_with_env(src, &env, None);
        state.canvas_dirty = true;
        state.left_dirty = false;
        state.inspector_dirty = false;

        let stage_ent = app
            .world_mut()
            .spawn((Node::default(), UiCanvasStageRoot))
            .id();

        app.insert_resource(AppViewMode::Workbench)
            .insert_resource(WorkbenchWorkspaceTab::Ui)
            .init_resource::<MultiWindowManager>()
            .insert_resource(project)
            .insert_resource(state)
            .init_resource::<Assets<bevy::image::Image>>()
            .add_message::<bevy::window::RequestRedraw>();

        app.world_mut()
            .run_system_once(rebuild_ui_editor_views)
            .unwrap();

        let children: Vec<Entity> = app
            .world()
            .get::<Children>(stage_ent)
            .expect("stage children")
            .iter()
            .collect();
        let mut roles = Vec::new();
        let mut slice_images: Vec<(usize, Vec<u8>, UVec2, [u32; 4])> = Vec::new();
        let images = app.world().resource::<Assets<bevy::image::Image>>();
        for child in children {
            if let Some(layer) = app.world().get::<UiCanvasCompositedLayer>(child) {
                roles.push(StageChildRole::CompositedSlice(layer.0));
                let img_node = app.world().get::<ImageNode>(child).unwrap();
                let img = images.get(&img_node.image).unwrap();
                assert_eq!(
                    img.size(),
                    UVec2::new(layer.1[2], layer.1[3]),
                    "slice image must be sized to its cropped dirty rect"
                );
                slice_images.push((layer.0, img.data.clone().unwrap(), img.size(), layer.1));
            } else if let Some(vis) = app.world().get::<UiCanvasVisualNode>(child) {
                roles.push(StageChildRole::VisualWidget(vis.0));
            } else if let Some(wbox) = app.world().get::<UiCanvasWidgetBox>(child) {
                roles.push(StageChildRole::EditorOverlayBox(wbox.0));
            }
        }
        (roles, slice_images, app)
    };

    // Case A: `Text` authored BEFORE overlapping opaque `Image`:
    // Expected order under `UiCanvasStageRoot`:
    //   Slice(0) [backdrop] -> VisualWidget(text_id=1) -> Slice(1) [opaque red image] -> EditorOverlayBoxes!
    let src_text_then_image = "global fn view() -> UiNode {\n    box {\n        text(\"Covered\").position(20, 20).size(80, 40)\n        image(\"ui/opaque_red\").position(20, 20).size(80, 60)\n    }\n}\n";
    let (roles_a, slices_a, _app_a) = inspect_stage(src_text_then_image, BlendSpace::Linear);
    assert_eq!(
        roles_a,
        vec![
            StageChildRole::CompositedSlice(0),
            StageChildRole::VisualWidget(1),
            StageChildRole::CompositedSlice(1),
            StageChildRole::EditorOverlayBox(0),
            StageChildRole::EditorOverlayBox(1),
            StageChildRole::EditorOverlayBox(2),
        ],
        "opaque Image authored after Text must spawn in a composited slice AFTER Text while keeping editor boxes on top"
    );
    assert_eq!(slices_a.len(), 2);
    // Slice 1 is cropped to the red image's dirty bounds `(20, 20, 80, 60)` (R4b-P1) and holds
    // opaque red `[220, 30, 40, 255]` there (covering Text); everything outside is untouched.
    let (_, ref slice1_rgba, slice1_sz, slice1_rect) = slices_a[1];
    assert_eq!(slice1_rect, [20, 20, 80, 60]);
    assert_eq!(slice1_sz, UVec2::new(80, 60));
    assert_eq!(slice_px(slice1_rgba, slice1_rect, 30, 30), [220, 30, 40, 255]);
    assert_eq!(slice_px(slice1_rgba, slice1_rect, 5, 5), [0, 0, 0, 0]);

    // Case B: `Image` authored BEFORE `Text`:
    // Expected order: Slice(0) [backdrop + blue image] -> VisualWidget(text_id=2) -> EditorOverlayBoxes (only 1 slice!).
    let src_image_then_text = "global fn view() -> UiNode {\n    box {\n        image(\"ui/opaque_blue\").position(20, 20).size(80, 60)\n        text(\"On Top\").position(20, 20).size(80, 40)\n    }\n}\n";
    let (roles_b, slices_b, _app_b) = inspect_stage(src_image_then_text, BlendSpace::Linear);
    assert_eq!(
        roles_b,
        vec![
            StageChildRole::CompositedSlice(0),
            StageChildRole::VisualWidget(2),
            StageChildRole::EditorOverlayBox(0),
            StageChildRole::EditorOverlayBox(1),
            StageChildRole::EditorOverlayBox(2),
        ],
        "Image authored before Text must paint in Slice 0 beneath Text with no redundant trailing slice"
    );
    assert_eq!(slices_b.len(), 1);

    // Case C: Translucent 50% black image authored AFTER `Text` over a white root `box`:
    // - Inside `Text` rect `(20, 20, 60, 30)`: Slice 1 stays translucent so `Text` glyphs dim
    //   underneath, with destination-aware alpha so the linear-blending editor camera reproduces
    //   the exact working-space result over the non-glyph backdrop (R4b-P2: no seam).
    // - Outside `Text` rect `(150, 50)`: Slice 1 preserves exact destination-blended color (`~128` in Srgb vs `~188` in Linear)!
    let src_translucent_over_text = "global fn view() -> UiNode {\n    box {\n        text(\"Dimmed\").position(20, 20).size(60, 30)\n        image(\"ui/dim_half\").position(0, 0).size(200, 100)\n    }.surface(1.0, 1.0, 1.0, 1.0)\n}\n";
    let (_roles_c, slices_c, _app_c) = inspect_stage(src_translucent_over_text, BlendSpace::Srgb);
    assert_eq!(slices_c.len(), 2);
    let (_, ref srgb_slice0, _, srgb_rect0) = slices_c[0];
    let (_, ref srgb_slice1, _, srgb_rect1) = slices_c[1];
    let over_text = slice_px(srgb_slice1, srgb_rect1, 30, 25);
    let over_white_bg = slice_px(srgb_slice1, srgb_rect1, 150, 50);
    assert!(
        over_text[3] >= 127 && over_text[3] < 255,
        "translucent overlay over Text rect must stay translucent with >= 50% coverage, got {}",
        over_text[3]
    );
    let backdrop = slice_px(srgb_slice0, srgb_rect0, 30, 25);
    let displayed = camera_linear_blend_srgb8(over_text, backdrop);
    assert!(
        (displayed[0] as i32 - 128).abs() <= 2,
        "BlendSpace::Srgb: camera-blended non-glyph pixel inside Text rect must match ~128 outside, got {}",
        displayed[0]
    );
    assert_eq!(over_white_bg[3], 255);
    assert!(
        (over_white_bg[0] as i32 - 128).abs() <= 1,
        "BlendSpace::Srgb 50% black over white outside Text rect must stay ~128 (not 188), got {}",
        over_white_bg[0]
    );

    let (_roles_c_lin, slices_c_lin, _app_c_lin) =
        inspect_stage(src_translucent_over_text, BlendSpace::Linear);
    let (_, ref lin_slice1, _, lin_rect1) = slices_c_lin[1];
    let lin_over_white_bg = slice_px(lin_slice1, lin_rect1, 150, 50);
    assert_eq!(lin_over_white_bg[3], 255);
    assert!(
        (lin_over_white_bg[0] as i32 - 188).abs() <= 1,
        "BlendSpace::Linear 50% black over white outside Text rect must stay ~188, got {}",
        lin_over_white_bg[0]
    );
    let lin_over_text = slice_px(lin_slice1, lin_rect1, 30, 25);
    assert!(
        (lin_over_text[3] as i32 - 128).abs() <= 1,
        "BlendSpace::Linear overlay over Text rect keeps exact ~50% alpha, got {}",
        lin_over_text[3]
    );

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn t10_live_ui_canvas_drag_recomposes_artwork_at_current_rect_before_release() {
    use super::canvas_gestures::handle_ui_canvas_drag;
    use super::components::{UiCanvasCompositedLayer, UiCanvasStageRoot};
    use super::state::{ActiveUiDrag, UiDragKind, quick_hash};
    use crate::layout::WorkbenchWorkspaceTab;
    use crate::model::ui_document::parse_ui_document_entry_with_env;
    use crate::ui::multi_window::MultiWindowManager;
    use crate::ui::start_screen::AppViewMode;
    use bevy::input::mouse::MouseMotion;
    use bevy::window::PrimaryWindow;

    let tmp = std::env::temp_dir().join(format!(
        "hiraku_ui_live_drag_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(tmp.join("textures")).unwrap();
    std::fs::write(
        tmp.join("settings.hson"),
        ".{ canvasSize: [200, 100], texturesDir: \"textures\" }\n",
    )
    .unwrap();
    image::RgbaImage::from_pixel(40, 40, image::Rgba([40, 220, 80, 255]))
        .save(tmp.join("textures/chip.png"))
        .unwrap();
    std::fs::write(
        tmp.join("textures/chip.texture.hson"),
        ".{ name: \"ui/chip\", image: \"chip.png\" }\n",
    )
    .unwrap();

    let src = "global fn view() -> UiNode {\n    box {\n        image(\"ui/chip\").position(10, 10).size(40, 40)\n    }\n}\n";
    let mut project = EditorProject::load_embedded_demo();
    project.root = tmp.clone();
    project.canvas_size = (200, 100);
    project.documents.insert(
        "ui/drag_test.hks".into(),
        ScriptDocument::from_source("ui/drag_test.hks".into(), src.into(), false),
    );

    let mut state = UiEditorState::default();
    state.active_doc = Some("ui/drag_test.hks".into());
    state.show_grid = false;
    let env = state.build_preview_environment(&project, src);
    state.model = parse_ui_document_entry_with_env(src, &env, None);
    state.canvas_dirty = true;
    state.left_dirty = false;
    state.inspector_dirty = false;

    let mut app = App::new();
    let stage_ent = app
        .world_mut()
        .spawn((Node::default(), UiCanvasStageRoot))
        .id();
    let mut win = Window::default();
    win.set_physical_cursor_position(Some(bevy::math::DVec2::new(120.0, 45.0)));
    app.world_mut().spawn((win, PrimaryWindow));

    let mut mouse = ButtonInput::<MouseButton>::default();
    mouse.press(MouseButton::Left);

    app.insert_resource(AppViewMode::Workbench)
        .insert_resource(WorkbenchWorkspaceTab::Ui)
        .init_resource::<MultiWindowManager>()
        .insert_resource(mouse)
        .insert_resource(project)
        .insert_resource(state)
        .init_resource::<Assets<bevy::image::Image>>()
        .add_message::<MouseMotion>()
        .add_message::<bevy::window::RequestRedraw>()
        .add_systems(
            Update,
            (handle_ui_canvas_drag, rebuild_ui_editor_views).chain(),
        );

    // Initial build: green artwork sits at `(10, 10, 40, 40)`, NOT at `(130, 30)`.
    app.update();
    let sample_stage_pixel = |app: &App, x: u32, y: u32| -> [u8; 4] {
        let children = app.world().get::<Children>(stage_ent).unwrap();
        let slice_ent = children
            .iter()
            .find(|&e| app.world().get::<UiCanvasCompositedLayer>(e).is_some())
            .expect("composited layer");
        let img_node = app.world().get::<ImageNode>(slice_ent).unwrap();
        let img = app
            .world()
            .resource::<Assets<bevy::image::Image>>()
            .get(&img_node.image)
            .unwrap();
        let idx = ((y * img.width() + x) as usize) * 4;
        img.data.as_ref().unwrap()[idx..idx + 4].try_into().unwrap()
    };
    assert_eq!(sample_stage_pixel(&app, 20, 20), [40, 220, 80, 255]);
    assert_ne!(sample_stage_pixel(&app, 140, 40), [40, 220, 80, 255]);

    // Begin an active Move drag on widget 1 (`image("ui/chip")`) while Left mouse remains held,
    // and move cursor by `(+120 * scale, +20 * scale)` -> new rect `(130, 30, 40, 40)`!
    let scale = app.world().resource::<UiEditorState>().canvas_scale;
    {
        let doc = &app.world().resource::<EditorProject>().documents["ui/drag_test.hks"];
        let doc_gen = doc.source_generation;
        let doc_hash = quick_hash(&doc.source);
        let mut st = app.world_mut().resource_mut::<UiEditorState>();
        let node = st.model.nodes[1].clone();
        let snapshot = st.model.clone();
        st.drag = Some(ActiveUiDrag {
            doc_path: "ui/drag_test.hks".into(),
            source_generation: doc_gen,
            source_hash: doc_hash,
            widget_id: 1,
            kind: UiDragKind::Move,
            is_flow_child: false,
            entry_name: st.model.outline.active_entry_name.clone(),
            callee_name: node.callee_name,
            invocation_span: node.invocation_span,
            weighted_axis: None,
            layout_snapshot: snapshot,
            start_cursor: Vec2::new(100.0, 100.0),
            start_rect: [10.0, 10.0, 40.0, 40.0],
            current_rect: [10.0, 10.0, 40.0, 40.0],
        });
    }
    {
        let mut q_win = app
            .world_mut()
            .query_filtered::<&mut Window, With<PrimaryWindow>>();
        let mut win = q_win.single_mut(app.world_mut()).unwrap();
        win.set_physical_cursor_position(Some(
            Vec2::new(100.0 + 120.0 * scale, 100.0 + 20.0 * scale).as_dvec2(),
        ));
    }
    app.world_mut()
        .write_message(MouseMotion { delta: Vec2::new(12.0, 4.0) });

    app.update();

    // While mouse is STILL pressed (before source commit!), composited artwork must have moved
    // out of `(20, 20)` and into `(140, 40)`!
    assert!(
        app.world().resource::<UiEditorState>().drag.is_some(),
        "drag must still be active while mouse button is held"
    );
    assert_ne!(
        sample_stage_pixel(&app, 20, 20),
        [40, 220, 80, 255],
        "old artwork rect must clear during live drag"
    );
    assert_eq!(
        sample_stage_pixel(&app, 140, 40),
        [40, 220, 80, 255],
        "composited artwork must track drag.current_rect live during drag"
    );

    let _ = std::fs::remove_dir_all(&tmp);
}

/// Samples a cropped composited slice at canvas/compositor pixel `(x, y)`; pixels outside the
/// slice's crop rect are fully transparent by construction.
fn slice_px(rgba: &[u8], rect: [u32; 4], x: u32, y: u32) -> [u8; 4] {
    let [rx, ry, rw, rh] = rect;
    if x < rx || y < ry || x >= rx + rw || y >= ry + rh {
        return [0, 0, 0, 0];
    }
    let idx = (((y - ry) * rw + (x - rx)) as usize) * 4;
    rgba[idx..idx + 4].try_into().unwrap()
}

/// Simulates the editor UI camera: straight-alpha `Rgba8UnormSrgb` `src` blended over opaque
/// `dst` in LINEAR light, re-encoded to sRGB8.
fn camera_linear_blend_srgb8(src: [u8; 4], dst: [u8; 4]) -> [u8; 3] {
    use crate::model::texture_decode::{linear_to_srgb_u8, srgb_to_linear_f32};
    let a = f32::from(src[3]) / 255.0;
    std::array::from_fn(|c| {
        let s = srgb_to_linear_f32(f32::from(src[c]) / 255.0);
        let d = srgb_to_linear_f32(f32::from(dst[c]) / 255.0);
        linear_to_srgb_u8(s * a + d * (1.0 - a))
    })
}

#[test]
fn r4b_p1_compositor_slices_are_cropped_to_dirty_bounds_and_byte_budgeted() {
    use super::MAX_UI_PREVIEW_SLICE_BYTES;
    use super::state::{UiCanvasCompositor, UiDepthFlush};
    use hiraku_engine::BlendSpace;

    // A) 1024x1024 canvas, 100 alternating small artwork / text groups: every overlay slice is
    //    cropped to its own 48x40 dirty rect instead of a full 4 MiB canvas image.
    let mut comp = UiCanvasCompositor::new(1024, 1024, [0.1, 0.1, 0.1], BlendSpace::Linear);
    let mut slices = Vec::new();
    for i in 0..100u32 {
        let rect = [((i % 10) * 100) as f32 + 3.0, ((i / 10) * 100) as f32 + 5.0, 48.0, 40.0];
        comp.fill_rect(rect, [0.8, 0.2, 0.3, 0.6]);
        match comp.request_depth_flush() {
            UiDepthFlush::Slice(s) => slices.push((i, s)),
            UiDepthFlush::Empty => panic!("painted slice must not be empty"),
            UiDepthFlush::Coarse => panic!("small slices must fit the budget"),
        }
        comp.mark_uncomposited_rect(rect);
    }
    assert!(comp.flush_slice().is_none(), "no trailing artwork -> no empty trailing slice");
    assert_eq!(slices.len(), 100);
    // Slice 0: opaque full-canvas backdrop (includes group 0's artwork).
    assert_eq!(slices[0].1.rect, [0, 0, 1024, 1024]);
    let mut total = 0usize;
    for (i, s) in &slices {
        assert_eq!(s.byte_len(), (s.rect[2] * s.rect[3] * 4) as usize);
        total += s.byte_len();
        if *i > 0 {
            assert_eq!(
                s.rect,
                [(i % 10) * 100 + 3, (i / 10) * 100 + 5, 48, 40],
                "overlay slice {i} must be cropped to its dirty bounds"
            );
        }
    }
    assert_eq!(total, comp.emitted_slice_bytes());
    assert_eq!(total, 1024 * 1024 * 4 + 99 * 48 * 40 * 4);
    assert!(total <= MAX_UI_PREVIEW_SLICE_BYTES);
    assert!(!comp.is_coarse_merge());

    // B) 100 alternating LARGE artwork / text groups (naively ~144 MiB of slices): the aggregate
    //    slice bytes stay within the budget by degrading to one coarse trailing slice.
    let mut comp = UiCanvasCompositor::new(1024, 1024, [0.1, 0.1, 0.1], BlendSpace::Srgb);
    let budget = comp.effective_slice_byte_budget();
    assert_eq!(budget, MAX_UI_PREVIEW_SLICE_BYTES);
    let mut total = 0usize;
    let mut slice_count = 0usize;
    let mut coarse_groups = 0usize;
    for i in 0..100u32 {
        let off = (i % 7) as f32 * 20.0;
        let rect = [off, off, 600.0, 600.0];
        comp.fill_rect(rect, [0.2, 0.4, 0.9, 0.5]);
        match comp.request_depth_flush() {
            UiDepthFlush::Slice(s) => {
                assert_eq!(s.byte_len(), (s.rect[2] * s.rect[3] * 4) as usize);
                if slice_count > 0 {
                    assert_eq!(&s.rect[2..], &[600, 600], "overlay slice sized to dirty bounds");
                }
                total += s.byte_len();
                slice_count += 1;
                comp.mark_uncomposited_rect(rect);
            }
            UiDepthFlush::Empty => panic!("painted slice must not be empty"),
            UiDepthFlush::Coarse => coarse_groups += 1,
        }
    }
    let trailing = comp.flush_slice().expect("coarse trailing slice");
    total += trailing.byte_len();
    slice_count += 1;
    assert!(comp.is_coarse_merge(), "budget overflow must switch to coarse merging");
    assert!(coarse_groups > 0);
    assert!(slice_count < 20, "coarse merging must bound the slice count, got {slice_count}");
    assert_eq!(total, comp.emitted_slice_bytes());
    assert!(
        total <= budget,
        "aggregate slice bytes {total} must stay within budget {budget}"
    );
}

#[test]
fn r4b_p1_ui_preview_rebuild_emits_cropped_positioned_slices_for_alternating_groups() {
    use super::components::{UiCanvasCompositedLayer, UiCanvasStageRoot, UiCanvasVisualNode};
    use super::MAX_UI_PREVIEW_SLICE_BYTES;
    use crate::layout::WorkbenchWorkspaceTab;
    use crate::model::ui_document::parse_ui_document_entry_with_env;
    use crate::ui::multi_window::MultiWindowManager;
    use crate::ui::start_screen::AppViewMode;

    let mut src = String::from("global fn view() -> UiNode {\n    box {\n");
    let mut rects = Vec::new();
    for i in 0..30u32 {
        let (x, y) = ((i % 10) * 20, (i / 10) * 30);
        rects.push([x, y, 16, 12]);
        src.push_str(&format!(
            "        box {{ }}.position({x}, {y}).size(16, 12).surface(0.9, 0.2, 0.1, 0.5)\n        text(\"t{i}\").position({x}, {y}).size(16, 12)\n"
        ));
    }
    src.push_str("    }\n}\n");

    let mut app = App::new();
    app.add_plugins((
        TaskPoolPlugin::default(),
        bevy::asset::AssetPlugin::default(),
        bevy::scene::ScenePlugin,
    ))
    .init_asset::<Font>()
    .init_asset::<bevy::image::Image>();
    let mut project = EditorProject::load_embedded_demo();
    project.canvas_size = (200, 100);
    project.documents.insert(
        "ui/slices_test.hks".into(),
        ScriptDocument::from_source("ui/slices_test.hks".into(), src.clone(), false),
    );
    let mut state = UiEditorState::default();
    state.active_doc = Some("ui/slices_test.hks".into());
    state.show_grid = false;
    let env = state.build_preview_environment(&project, &src);
    state.model = parse_ui_document_entry_with_env(&src, &env, None);
    state.canvas_dirty = true;
    state.left_dirty = false;
    state.inspector_dirty = false;
    let stage_ent = app
        .world_mut()
        .spawn((Node::default(), UiCanvasStageRoot))
        .id();
    app.insert_resource(AppViewMode::Workbench)
        .insert_resource(WorkbenchWorkspaceTab::Ui)
        .init_resource::<MultiWindowManager>()
        .insert_resource(project)
        .insert_resource(state)
        .init_resource::<Assets<bevy::image::Image>>()
        .add_message::<bevy::window::RequestRedraw>();
    app.world_mut()
        .run_system_once(rebuild_ui_editor_views)
        .unwrap();

    let children: Vec<Entity> = app
        .world()
        .get::<Children>(stage_ent)
        .expect("stage children")
        .iter()
        .collect();
    let images = app.world().resource::<Assets<bevy::image::Image>>();
    let mut slices = Vec::new();
    let mut visual_count = 0usize;
    for child in children {
        if let Some(layer) = app.world().get::<UiCanvasCompositedLayer>(child) {
            let img = images
                .get(&app.world().get::<ImageNode>(child).unwrap().image)
                .unwrap();
            assert_eq!(img.size(), UVec2::new(layer.1[2], layer.1[3]));
            let node = app.world().get::<Node>(child).unwrap();
            assert_eq!(node.position_type, PositionType::Absolute);
            slices.push((layer.0, layer.1, img.data.as_ref().unwrap().len()));
        } else if app.world().get::<UiCanvasVisualNode>(child).is_some() {
            visual_count += 1;
        }
    }
    assert_eq!(visual_count, 30);
    // Slice 0 (full backdrop incl. group 0 artwork) + one cropped slice per later group.
    assert_eq!(slices.len(), 30, "slices: {slices:?}");
    assert_eq!(slices[0].1, [0, 0, 200, 100]);
    for (k, (idx, rect, bytes)) in slices.iter().enumerate() {
        assert_eq!(*idx, k);
        assert_eq!(*bytes, (rect[2] * rect[3] * 4) as usize);
        if k > 0 {
            assert_eq!(*rect, rects[k], "slice {k} must be cropped to its widget's dirty rect");
        }
    }
    let total: usize = slices.iter().map(|s| s.2).sum();
    assert_eq!(total, 200 * 100 * 4 + 29 * 16 * 12 * 4);
    assert!(total <= MAX_UI_PREVIEW_SLICE_BYTES);
    assert_eq!(
        app.world()
            .resource::<UiEditorState>()
            .composited_canvas_handles
            .len(),
        30
    );
}

#[test]
fn r4b_p2_srgb_overlay_inside_uncomposited_rect_matches_outside_after_camera_blend() {
    use super::state::UiCanvasCompositor;
    use hiraku_engine::BlendSpace;

    for (backdrop, overlay) in [
        ([1.0, 1.0, 1.0], [0.0, 0.0, 0.0, 0.5]),
        ([0.2, 0.6, 0.9], [0.95, 0.1, 0.2, 0.3]),
        ([0.05, 0.05, 0.05], [1.0, 1.0, 1.0, 0.5]),
    ] {
        for blend_space in [BlendSpace::Srgb, BlendSpace::Linear] {
            let mut comp = UiCanvasCompositor::new(4, 1, backdrop, blend_space);
            let base = comp.flush_slice().expect("base slice");
            // Uncomposited `Text` widget rect covers pixels 0..2 (empty non-glyph regions).
            comp.mark_uncomposited_rect([0.0, 0.0, 2.0, 1.0]);
            comp.fill_rect([0.0, 0.0, 4.0, 1.0], overlay);
            let slice = comp.flush_slice().expect("overlay slice");
            assert_eq!(slice.rect, [0, 0, 4, 1]);
            let inside = slice_px(&slice.rgba, slice.rect, 0, 0);
            let outside = slice_px(&slice.rgba, slice.rect, 3, 0);
            assert_eq!(outside[3], 255, "outside uncomposited rects stays opaque-exact");
            assert!(inside[3] < 255, "inside stays translucent so glyphs show through");
            assert!(
                f32::from(inside[3]) >= overlay[3] * 255.0 - 1.0,
                "glyphs must be covered by at least the authored coverage"
            );
            let displayed =
                camera_linear_blend_srgb8(inside, slice_px(&base.rgba, base.rect, 0, 0));
            for c in 0..3 {
                assert!(
                    (i32::from(displayed[c]) - i32::from(outside[c])).abs() <= 2,
                    "{blend_space:?} backdrop {backdrop:?} overlay {overlay:?}: camera-blended \
                     channel {c} inside rect {} must match outside {}",
                    displayed[c],
                    outside[c]
                );
            }
            if blend_space == BlendSpace::Linear {
                assert!(
                    (f32::from(inside[3]) - overlay[3] * 255.0).abs() <= 1.0,
                    "Linear mode keeps the exact authored alpha"
                );
            }
        }
    }
}

#[test]
fn r4b_p3_texture_freshness_pass_syncs_and_probes_settings_once_per_rebuild() {
    let tmp = std::env::temp_dir().join(format!(
        "hiraku_ui_r4b_p3_freshness_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(tmp.join("textures")).unwrap();
    std::fs::write(
        tmp.join("settings.hson"),
        ".{ canvasSize: [200, 100], texturesDir: \"textures\" }\n",
    )
    .unwrap();
    let names = ["ui/a", "ui/b", "ui/c", "ui/missing"];
    for (i, name) in names.iter().take(3).enumerate() {
        let file = name.trim_start_matches("ui/");
        image::RgbaImage::from_pixel(8 + i as u32, 8, image::Rgba([10, 20, 30, 255]))
            .save(tmp.join(format!("textures/{file}.png")))
            .unwrap();
        std::fs::write(
            tmp.join(format!("textures/{file}.texture.hson")),
            format!(".{{ name: \"{name}\", image: \"{file}.png\" }}\n"),
        )
        .unwrap();
    }
    let mut project = EditorProject::load_embedded_demo();
    project.psd_overlay = Default::default();
    project.root = tmp.clone();
    project.canvas_size = (200, 100);
    let mut state = UiEditorState::default();
    let mut images = Assets::<bevy::image::Image>::default();

    // First rebuild: cold caches; one shared pass resolves every texture (twice each).
    let mut pass = state.begin_texture_pass(&project);
    for _ in 0..2 {
        for name in &names[..3] {
            assert!(
                state
                    .resolve_texture_handle_with(name, &project, &mut images, &mut pass)
                    .is_some()
            );
        }
        assert!(
            state
                .resolve_texture_handle_with("ui/missing", &project, &mut images, &mut pass)
                .is_none()
        );
    }
    assert_eq!(pass.settings_probes, 1, "settings.hson probed once per rebuild pass");

    // Second rebuild: warm caches verified once by the sync; lookups reuse the verification.
    let mut pass = state.begin_texture_pass(&project);
    assert!(pass.cache_verified);
    for name in &names[..3] {
        assert!(
            state
                .resolve_texture_handle_with(name, &project, &mut images, &mut pass)
                .is_some()
        );
    }
    assert_eq!(pass.settings_probes, 1, "warm rebuild still probes settings.hson once");

    let _ = std::fs::remove_dir_all(&tmp);
}
