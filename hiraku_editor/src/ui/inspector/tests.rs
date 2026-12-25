use super::apply::ApplyOutcome;
use super::persistence::collect_project_profile_keys;
use super::state::{InspectorFormRoot, InspectorSourcePreview};
use super::*;
use crate::model::{CommandKind, ScriptDocument, can_split_deferred};
use crate::ui::widgets::{
    DialogHost, DialogShell, DropdownOption as WidgetDropdownOption, DropdownSpec,
    EditorWidgetsPlugin, OverlayStack, PropertyControl, PropertyEdit, PropertyFormState,
    ValidationState, spawn_dropdown_overlay,
};
use bevy::clipboard::Clipboard;
use bevy::ecs::system::RunSystemOnce;
use bevy::input_focus::{FocusCause, InputFocus};
use bevy::text::{EditableText, FontCx, LayoutCx, TextEdit, apply_text_edits};
use bevy::window::RequestRedraw;

#[test]
fn compile_schema_defaults() {
    let schema = story_fluent_schema();
    let project = EditorProject::load_embedded_demo();
    let sample_receivers: &[(&str, &str)] = &[
        ("Actor", "let actor = char(\"Hero\")\nactor"),
        ("ActorBuilder", "char(\"Hero\").pose(\"neutral\")"),
        ("AudioStopBuilder", "audio.stop(.bgm)"),
        ("AudioVolumeBuilder", "audio.volume(.bgm, 0.5)"),
        ("CameraBuilder", "camera(.canvas)"),
        ("CompositionRevealBuilder", "scene.revealComposition()"),
        ("CountdownBuilder", "let t = clock.countdown()"),
        ("CurtainBuilder", "scene.curtain(1.0)"),
        ("DelayBuilder", "delay()"),
        ("MovieStopBuilder", "movie.stop()"),
        ("MusicBuilder", "bgm(\"theme\")"),
        ("PictureHideBuilder", "scene.hidePicture(\"p1\")"),
        ("PictureShowBuilder", "bg(\"bg/default\")"),
        ("PictureTintBuilder", "scene.tintPicture(\"p1\", 255, 255, 255, 255)"),
        ("PictureTransformBuilder", "scene.transformPicture(\"p1\")"),
        ("PrinterHideBuilder", "printer.hide()"),
        ("SceneClipBuilder", "scene.clipRect(\"c1\", 640, 360)"),
        ("SceneFadeBuilder", "scene.hideCharacters()"),
        ("SceneTimedBuilder", "scene.shake(8, 8, 50ms)"),
        ("SfxBuilder", "sfx(\"click\")"),
        ("UiMountBuilder", "let h = ui.mount(@ui.hud.view)"),
        ("VoiceBuilder", "voice(\"v001\")"),
    ];
    let mut errors = Vec::new();
    for &(builder_name, receiver_prefix) in sample_receivers {
        let Some(builder) = schema.builder(builder_name) else {
            continue;
        };
        for method in &builder.methods {
            if matches!(method.name.as_str(), "commit" | "await") {
                continue;
            }
            let args = default_fluent_method_args(method, &project, None);
            let call = format!(".{}({})", method.name, args.join(", "));
            let source = format!("{receiver_prefix}{call}\n");
            let diags = crate::model::snippet_tests::check_story("startup.hks", &source);
            if !diags.is_empty() {
                errors.push(format!("{builder_name}{call}: {}", diags[0].message));
            }
        }
    }
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

#[test]
fn dropdown_popup_flips_upward_and_filters_methods_preserving_indices() {
    let items: Vec<DropdownOption> = [
        ".at(Position)",
        ".layer(Int)",
        ".size(Float, Float)",
        ".tint(Int, Int, Int, Int)",
        ".time(Duration)",
        ".looped(Bool)",
        ".transition(String)",
        ".alpha(Float)",
        ".scale(Float)",
        ".anchor(Float, Float)",
    ]
    .iter()
    .map(|lbl| DropdownOption {
        label: (*lbl).to_string(),
        insert_value: (*lbl).to_string(),
        detail: "method".to_string(),
        selected: false,
    })
    .collect();

    let (x, y, w, has_filter) = compute_dropdown_popup_rect(
        items.len(),
        Vec2::new(1240.0, 820.0),
        790.0,
        240.0,
        Vec2::new(1540.0, 920.0),
    );
    assert!(has_filter);
    assert!(x + w <= 1540.0 - 8.0);
    assert!(y < 790.0, "expected popup to flip above trigger, got y={y}");
    assert!(y >= 8.0);

    assert_eq!(filter_dropdown_indices(&items, "size"), vec![2]);
    assert_eq!(filter_dropdown_indices(&items, "looped"), vec![5]);
    assert_eq!(filter_dropdown_indices(&items, "tint"), vec![3]);
    assert_eq!(
        filter_dropdown_indices(&items, ""),
        (0..items.len()).collect::<Vec<_>>()
    );
}

#[test]
fn fluent_ordered_list_insertion_swapping_and_exclusive_group_replacement() {
    let mut mods = vec![
        FluentModifierCall {
            method: "pose".into(),
            args: vec!["\"neutral\"".into()],
        },
        FluentModifierCall {
            method: "at".into(),
            args: vec![".center".into()],
        },
        FluentModifierCall {
            method: "show".into(),
            args: vec![],
        },
        FluentModifierCall {
            method: "await".into(),
            args: vec![],
        },
    ];

    insert_fluent_modifier_smart(
        &mut mods,
        FluentModifierCall {
            method: "pose".into(),
            args: vec!["\"blush\"".into()],
        },
        true,
    );
    assert_eq!(mods[0].args, vec!["\"neutral\""]);
    assert_eq!(mods[1].args, vec!["\"blush\""]);
    assert_eq!(mods[2].method, "at");
    assert_eq!(mods.last().unwrap().method, "await");

    assert!(swap_fluent_modifiers(&mut mods, 0, 1));
    assert_eq!(mods[0].args, vec!["\"blush\""]);
    assert_eq!(mods[1].args, vec!["\"neutral\""]);

    insert_fluent_modifier_smart(
        &mut mods,
        FluentModifierCall {
            method: "scale".into(),
            args: vec!["0.9".into()],
        },
        false,
    );
    assert_eq!(mods[mods.len() - 2].method, "scale");
    assert_eq!(mods.last().unwrap().method, "await");

    let vis_group = vec!["show".to_string(), "hide".to_string()];
    set_fluent_exclusive_group_modifier(
        &mut mods,
        &vis_group,
        Some(FluentModifierCall {
            method: "hide".into(),
            args: vec![],
        }),
    );
    assert!(mods.iter().any(|m| m.method == "hide"));
    assert!(!mods.iter().any(|m| m.method == "show"));

    set_fluent_exclusive_group_modifier(&mut mods, &vis_group, None);
    assert!(!mods.iter().any(|m| m.method == "hide" || m.method == "show"));
}

#[test]
fn add_fluent_modifier_dropdown_deduplicates_present_singletons_but_keeps_ordered_lists() {
    let project = EditorProject::load_embedded_demo();
    let draft = CommandFields::FluentCall {
        root_callee: "char".into(),
        receiver_is_var: false,
        builder_type: "ActorBuilder".into(),
        root_args: vec!["\"hero\"".into()],
        modifiers: vec![
            FluentModifierCall {
                method: "pose".into(),
                args: vec!["\"smile\"".into()],
            },
            FluentModifierCall {
                method: "scale".into(),
                args: vec!["1.0".into()],
            },
            FluentModifierCall {
                method: "await".into(),
                args: vec![],
            },
        ],
        handle_name: String::new(),
    };
    let opts = build_dropdown_options(
        &DropdownTarget::AddFluentModifier {
            current_builder: "ActorBuilder".into(),
        },
        &draft,
        &project,
        None,
    );
    assert!(!opts.iter().any(|o| o.insert_value == "scale"));
    assert!(!opts.iter().any(|o| o.insert_value == "await"));
    assert!(opts.iter().any(|o| o.insert_value == "pose"));
    assert!(opts.iter().any(|o| o.insert_value == "at"));
}

#[test]
fn condition_builder_systems_initialize_without_ecs_query_conflicts() {
    let mut world = World::new();
    IntoSystem::into_system(rebuild_inspector_on_change).initialize(&mut world);
    IntoSystem::into_system(sync_condition_popout_dialog_shell).initialize(&mut world);
    IntoSystem::into_system(rebuild_condition_popout_on_change).initialize(&mut world);
    IntoSystem::into_system(update_condition_drag).initialize(&mut world);
    IntoSystem::into_system(on_inspector_property_edited).initialize(&mut world);
    IntoSystem::into_system(on_condition_action_press).initialize(&mut world);
}

#[test]
fn condition_drag_target_handles_sibling_and_into_group_without_cycles() {
    let nodes = vec![
        (vec![], true, Rect::new(0.0, 0.0, 300.0, 200.0)),
        (vec![0], false, Rect::new(10.0, 30.0, 290.0, 70.0)),
        (vec![1], true, Rect::new(10.0, 80.0, 290.0, 180.0)),
        (vec![1, 0], false, Rect::new(20.0, 110.0, 280.0, 145.0)),
    ];

    let hit = compute_condition_drop_target(Vec2::new(100.0, 160.0), &[0], &nodes);
    assert_eq!(
        hit.map(|(k, _)| k),
        Some(ConditionDropKind::IntoGroup {
            group_path: vec![1]
        })
    );

    let hit = compute_condition_drop_target(Vec2::new(100.0, 118.0), &[0], &nodes);
    assert_eq!(
        hit.map(|(k, _)| k),
        Some(ConditionDropKind::BeforeSibling {
            parent_path: vec![1],
            index: 0,
        })
    );

    let hit = compute_condition_drop_target(Vec2::new(100.0, 120.0), &[1], &nodes);
    assert_eq!(
        hit.map(|(k, _)| k),
        Some(ConditionDropKind::IntoGroup { group_path: vec![] })
    );
}

#[test]
fn wave0_printer_speed_presets_are_positive_multipliers_and_ui_roles_include_book() {
    for &(val, _lbl) in PRINTER_SPEED_PRESETS {
        let parsed: f32 = val.parse().expect("numeric speed multiplier");
        assert!(parsed > 0.0, "printer.speed preset `{val}` must be > 0");
    }
    assert!(
        UI_ROLE_PRESETS.iter().any(|&(val, _)| val == ".book"),
        "UiRole presets must include `.book`"
    );
}

#[test]
fn wave0_fluent_param_label_prefers_schema_name_over_generic_arg_n() {
    let schema = story_fluent_schema();
    let actor_builder = schema.builder("ActorBuilder").expect("ActorBuilder");
    let tint = actor_builder
        .methods
        .iter()
        .find(|m| m.name == "tint")
        .expect("tint method");
    let labels: Vec<String> = tint
        .params
        .iter()
        .enumerate()
        .map(|(i, p)| fluent_param_label(i, p, tint.params.len() == 1))
        .collect();
    assert_eq!(labels, vec!["Red", "Green", "Blue", "Alpha"]);

    let project = EditorProject::load_embedded_demo();
    let actor = schema.builder("Actor").expect("Actor");
    let clip = actor
        .methods
        .iter()
        .find(|m| m.name == "clip")
        .expect("Actor.clip");
    assert_eq!(
        default_fluent_method_args(clip, &project, None),
        vec!["null"]
    );
}

#[test]
fn rgba_swatch_handles_byte_and_float_channel_ranges() {
    let tint_args = vec!["255".into(), "128".into(), "0".into(), "255".into()];
    let spec = rgba_channel_spec("tint", &tint_args).expect("tint spec");
    assert!(spec.is_byte_range && spec.has_alpha && spec.start_arg == 0);
    let (rgba, hex) = parse_rgba_preview(spec, &tint_args);
    assert_eq!(hex, "#FF8000FF");
    assert!((rgba[0] - 1.0).abs() < 0.01);
    assert_eq!(format_rgba_channel(0.5, true), "128");

    let light_args = vec![
        "\"sun\"".into(),
        "1.0".into(),
        "0.5".into(),
        "0.25".into(),
    ];
    let lspec = rgba_channel_spec("setLightColor", &light_args).expect("setLightColor spec");
    assert!(!lspec.is_byte_range && !lspec.has_alpha && lspec.start_arg == 1);
    let (_lrgba, lhex) = parse_rgba_preview(lspec, &light_args);
    assert_eq!(lhex, "#FF8040");
    assert_eq!(format_rgba_channel(0.5, false), "0.5");
}

#[test]
fn input_patch_toggle_and_fluent_family_switcher_preserve_context() {
    let mut patch = InputPatchModel::default();
    apply_input_patch_field(&mut patch, InputPatchField::Enabled, Some(false));
    apply_input_patch_field(&mut patch, InputPatchField::PermRollback, Some(false));
    let formatted = format_input_patch_expr(&patch);
    let reparsed = parse_input_patch_expr(&formatted).expect("reparse");
    assert_eq!(reparsed.enabled, Some(false));
    assert_eq!(
        reparsed.permissions.as_ref().and_then(|p| p.rollback),
        Some(false)
    );

    let project = EditorProject::load_embedded_demo();
    let mut draft = CommandFields::FluentCall {
        root_callee: "scene.picture".into(),
        receiver_is_var: false,
        builder_type: "PictureShowBuilder".into(),
        root_args: vec!["\"cg_overlay\"".into(), "\"bg_room\"".into()],
        modifiers: vec![FluentModifierCall {
            method: "time".into(),
            args: vec!["0.5s".into()],
        }],
        handle_name: String::new(),
    };
    assert!(switch_fluent_family_call(
        &mut draft,
        "scene.hidePicture",
        false,
        &project
    ));
    if let CommandFields::FluentCall {
        root_callee,
        root_args,
        modifiers,
        ..
    } = &draft
    {
        assert_eq!(root_callee, "scene.hidePicture");
        assert_eq!(
            root_args.first().map(String::as_str),
            Some("\"cg_overlay\"")
        );
        assert!(modifiers.iter().any(|m| m.method == "time"));
    } else {
        panic!("expected FluentCall");
    }
}

#[test]
fn fluent_family_switcher_emits_valid_defaults_for_post_process_noise_clip_and_tint() {
    let project = EditorProject::load_embedded_demo();

    let mut draft = CommandFields::FluentCall {
        root_callee: "scene.curtain".into(),
        receiver_is_var: false,
        builder_type: "CurtainBuilder".into(),
        root_args: vec!["1.0".into()],
        modifiers: Vec::new(),
        handle_name: String::new(),
    };
    assert!(switch_fluent_family_call(
        &mut draft,
        "scene.postProcess",
        false,
        &project
    ));
    if let CommandFields::FluentCall { root_args, .. } = &draft {
        assert_eq!(root_args.get(1).map(String::as_str), Some(".identity"));
    } else {
        panic!("expected FluentCall");
    }

    let mut pic = CommandFields::FluentCall {
        root_callee: "scene.picture".into(),
        receiver_is_var: false,
        builder_type: "PictureShowBuilder".into(),
        root_args: vec!["\"p1\"".into(), "\"bg\"".into()],
        modifiers: Vec::new(),
        handle_name: String::new(),
    };
    assert!(switch_fluent_family_call(
        &mut pic,
        "scene.noisePicture",
        false,
        &project
    ));
    if let CommandFields::FluentCall { root_args, .. } = &pic {
        assert_eq!(root_args, &["\"p1\"", "64", "64", "50ms"]);
    } else {
        panic!("expected FluentCall");
    }

    assert!(switch_fluent_family_call(
        &mut pic,
        "scene.tintPicture",
        false,
        &project
    ));
    if let CommandFields::FluentCall { root_args, .. } = &pic {
        assert_eq!(root_args, &["\"p1\"", "255", "255", "255", "255"]);
    } else {
        panic!("expected FluentCall");
    }

    let mut clip = CommandFields::FluentCall {
        root_callee: "scene.removeClip".into(),
        receiver_is_var: false,
        builder_type: "ClipRemoveBuilder".into(),
        root_args: vec!["\"mask1\"".into()],
        modifiers: Vec::new(),
        handle_name: String::new(),
    };
    assert!(switch_fluent_family_call(
        &mut clip,
        "scene.clipRect",
        false,
        &project
    ));
    if let CommandFields::FluentCall { root_args, .. } = &clip {
        assert_eq!(root_args, &["\"mask1\"", "640", "360"]);
    } else {
        panic!("expected FluentCall");
    }
}

fn make_single_script_project(source: &str) -> EditorProject {
    let mut project = EditorProject::load_embedded_demo();
    let path = "startup.hks".to_string();
    let mut doc = ScriptDocument::from_source(path.clone(), source.to_string(), false);
    doc.ensure_parsed();
    project.documents.insert(path.clone(), doc);
    project.open_tabs = vec![path.clone()];
    project.active_tab = Some(path);
    project.selected_command = Some(0);
    project.sync_authoring_index();
    project
}

fn setup_inspector_test_app(project: EditorProject) -> App {
    let mut app = App::new();
    app.add_plugins((
        TaskPoolPlugin::default(),
        bevy::asset::AssetPlugin::default(),
        bevy::scene::ScenePlugin,
        EditorWidgetsPlugin,
        InspectorPlugin,
    ))
    .init_asset::<Font>()
    .insert_resource(project)
    .init_resource::<ButtonInput<KeyCode>>()
    .init_resource::<ButtonInput<MouseButton>>()
    .init_resource::<FontCx>()
    .init_resource::<LayoutCx>()
    .init_resource::<Clipboard>()
    .add_message::<RequestRedraw>();
    app.world_mut().register_component::<Window>();
    app.world_mut().spawn((InspectorScrollArea, ScrollPosition::default()));
    app.world_mut().spawn((InspectorBody, Node::default()));
    app
}

fn find_input_for_field(world: &mut World, target_key: &InspectorField) -> Entity {
    let form_root = world
        .query_filtered::<Entity, With<InspectorFormRoot>>()
        .single(world)
        .expect("InspectorFormRoot mounted");
    let form_state = world
        .get::<PropertyFormState<InspectorField>>(form_root)
        .expect("PropertyFormState");
    let row_entity = *form_state
        .rows
        .get(target_key)
        .unwrap_or_else(|| panic!("missing PropertyRow for {target_key:?}"));

    let mut stack = vec![row_entity];
    while let Some(curr) = stack.pop() {
        if world.get::<EditableText>(curr).is_some() {
            return curr;
        }
        if let Some(children) = world.get::<Children>(curr) {
            for c in children.iter() {
                stack.push(c);
            }
        }
    }
    panic!("no EditableText found inside row {target_key:?}");
}

#[test]
fn zero_edit_seeding_and_caret_movement_do_not_dirty_project() {
    let initial_src = "profile.write(\"cleared\", true)\n";
    let project = make_single_script_project(initial_src);
    let mut app = setup_inspector_test_app(project);

    // Mount Inspector form on initial command.
    app.update();
    app.world_mut().run_system_once(apply_text_edits).unwrap();
    app.update();

    {
        let proj = app.world().resource::<EditorProject>();
        assert!(
            !proj.documents["startup.hks"].dirty,
            "initial mount must emit zero edits"
        );
        assert_eq!(proj.documents["startup.hks"].source, initial_src);
    }

    // Focus ProfileWriteKey and move caret without changing text.
    let key_input = find_input_for_field(app.world_mut(), &InspectorField::ProfileWriteKey);
    app.world_mut()
        .resource_mut::<InputFocus>()
        .set(key_input, FocusCause::Navigated);
    {
        let mut editable = app.world_mut().get_mut::<EditableText>(key_input).unwrap();
        editable.queue_edit(TextEdit::LineEnd(false));
        editable.queue_edit(TextEdit::Left(false));
    }
    app.world_mut().run_system_once(apply_text_edits).unwrap();
    app.update();

    let proj = app.world().resource::<EditorProject>();
    assert!(
        !proj.documents["startup.hks"].dirty,
        "caret movement must emit zero project edits"
    );
    assert_eq!(proj.documents["startup.hks"].source, initial_src);
}

#[test]
fn continuous_typing_in_property_form_preserves_focus_entity_undo_coalescing_and_live_preview() {
    let initial_src = "profile.write(\"flag\", true)\n";
    let project = make_single_script_project(initial_src);
    let mut app = setup_inspector_test_app(project);

    app.update();
    let key_input = find_input_for_field(app.world_mut(), &InspectorField::ProfileWriteKey);
    app.world_mut()
        .resource_mut::<InputFocus>()
        .set(key_input, FocusCause::Navigated);

    for suffix in ["_", "1", "2"] {
        {
            let mut editable = app.world_mut().get_mut::<EditableText>(key_input).unwrap();
            editable.queue_edit(TextEdit::LineEnd(false));
            editable.queue_edit(TextEdit::Insert(suffix.into()));
        }
        app.world_mut().run_system_once(apply_text_edits).unwrap();
        app.update();

        // Entity ID & InputFocus must stay rock-solid on every keystroke!
        let current_input =
            find_input_for_field(app.world_mut(), &InspectorField::ProfileWriteKey);
        assert_eq!(current_input, key_input, "input Entity must not be recreated while typing");
        assert_eq!(
            app.world().resource::<InputFocus>().get(),
            Some(key_input),
            "InputFocus must remain on the active input while typing"
        );
    }

    assert_eq!(
        app.world().resource::<EditorProject>().documents["startup.hks"].source,
        "profile.write(\"flag_12\", true)\n"
    );

    // Live Source Preview text reflects the updated `.hks` statement immediately.
    let preview_text = app
        .world_mut()
        .query_filtered::<&Text, With<InspectorSourcePreview>>()
        .single(app.world())
        .expect("InspectorSourcePreview")
        .0
        .clone();
    assert_eq!(preview_text, "profile.write(\"flag_12\", true)");

    // Single coalesced undo restores the original `"flag"` in one step.
    assert!(app.world_mut().resource_mut::<EditorProject>().undo_active());
    assert_eq!(
        app.world().resource::<EditorProject>().documents["startup.hks"].source,
        initial_src
    );
}

#[test]
fn incomplete_expression_marks_incomplete_without_degrading_command_to_raw() {
    let initial_src = "var score = 10\nscore = score + 1\n";
    let mut project = make_single_script_project(initial_src);
    project.selected_command = Some(1);
    let mut state = InspectorState::default();
    state.draft = project.selected_command_item().map(|c| c.fields.clone());

    // User deletes `1`, leaving an incomplete binary expression `"score +"`.
    let outcome = apply_property_edit(
        InspectorField::ValueExprInput,
        PropertyEdit::Text("score +".into()),
        &mut state,
        &mut project,
    );
    assert_eq!(outcome, ApplyOutcome::ValidationOnly);
    assert_eq!(
        project.documents["startup.hks"].source, initial_src,
        "incomplete draft must not corrupt .hks"
    );
    assert_eq!(
        project.documents["startup.hks"].commands[1].kind,
        CommandKind::Variable,
        "command must never degrade to CommandKind::Raw while typing"
    );

    // Schema reflects the user's draft buffer and ValidationState::Incomplete.
    let item = project.selected_command_item().unwrap().clone();
    let (_hdr, form) = build_command_inspector_schema(
        &item,
        state.draft.as_ref().unwrap(),
        state.semantic_draft.as_ref(),
        &state,
        &project,
    );
    let expr_row = form
        .sections
        .iter()
        .flat_map(|s| &s.rows)
        .find(|r| r.key == InspectorField::ValueExprInput)
        .expect("ValueExprInput row");
    assert_eq!(expr_row.state.validation, ValidationState::Incomplete);
    assert!(matches!(
        &expr_row.control,
        PropertyControl::Text { value, .. } if value == "score +"
    ));

    // Completing the expression commits cleanly and clears ValidationState::Incomplete.
    let outcome2 = apply_property_edit(
        InspectorField::ValueExprInput,
        PropertyEdit::Text("score + 5".into()),
        &mut state,
        &mut project,
    );
    assert_eq!(outcome2, ApplyOutcome::AppliedInPlace);
    assert_eq!(
        project.documents["startup.hks"].source,
        "var score = 10\nscore = score + 5\n"
    );
}

#[test]
fn lossless_semantic_roundtrips_for_profile_read_write_suspend_slot_and_project_fn() {
    // 1. Typed optional profile read preserves `: Bool?` AND `<Bool>`.
    {
        let src = "let cleared: Bool? = profile.read<Bool>(\"cleared\")\n";
        let mut project = make_single_script_project(src);
        let mut state = InspectorState::default();
        state.draft = project.selected_command_item().map(|c| c.fields.clone());
        let out = apply_property_edit(
            InspectorField::ProfileReadKey,
            PropertyEdit::Text("route/cleared_true".into()),
            &mut state,
            &mut project,
        );
        assert_eq!(out, ApplyOutcome::AppliedInPlace);
        assert_eq!(
            project.documents["startup.hks"].source,
            "let cleared: Bool? = profile.read<Bool>(\"route/cleared_true\")\n"
        );
    }

    // 2. Inferred profile read with Elvis fallback keeps `<String>` omitted.
    {
        let src = "let lang = profile.read(\"locale\") ?: \"ja\"\n";
        let mut project = make_single_script_project(src);
        let mut state = InspectorState::default();
        state.draft = project.selected_command_item().map(|c| c.fields.clone());
        let out = apply_property_edit(
            InspectorField::ProfileReadFallbackValue,
            PropertyEdit::Text("en".into()),
            &mut state,
            &mut project,
        );
        assert_eq!(out, ApplyOutcome::AppliedInPlace);
        assert_eq!(
            project.documents["startup.hks"].source,
            "let lang = profile.read(\"locale\") ?: \"en\"\n"
        );
    }

    // 3. `storage.setSuspendSlot()` untouched stays byte-identical; toggle emits `null` / `"continue"`;
    //    invalid save slot key (`"bad/slot"`) is rejected by `validate_save_slot_key`.
    {
        let src = "storage.setSuspendSlot()\n";
        let mut project = make_single_script_project(src);
        let mut state = InspectorState::default();
        state.draft = project.selected_command_item().map(|c| c.fields.clone());
        assert_eq!(project.documents["startup.hks"].source, src);

        assert_eq!(
            apply_property_edit(
                InspectorField::SuspendMode,
                PropertyEdit::NullableSet(true),
                &mut state,
                &mut project,
            ),
            ApplyOutcome::AppliedStructural
        );
        assert_eq!(
            project.documents["startup.hks"].source,
            "storage.setSuspendSlot(null)\n"
        );

        assert_eq!(
            apply_property_edit(
                InspectorField::SuspendMode,
                PropertyEdit::NullableSet(false),
                &mut state,
                &mut project,
            ),
            ApplyOutcome::AppliedStructural
        );
        assert_eq!(
            project.documents["startup.hks"].source,
            "storage.setSuspendSlot(\"continue\")\n"
        );

        // Save slot rejects `/` while profile keys allow `/`.
        assert_eq!(
            apply_property_edit(
                InspectorField::SaveSlotName,
                PropertyEdit::Text("bad/slot".into()),
                &mut state,
                &mut project,
            ),
            ApplyOutcome::ValidationOnly
        );
        assert_eq!(
            project.documents["startup.hks"].source,
            "storage.setSuspendSlot(\"continue\")\n"
        );
    }

    // 4. Cross-domain AuthoringIndex discovers profile keys from BOTH Story and UI `.hks` files.
    {
        let mut project = make_single_script_project("profile.write(\"story_flag\", true)\n");
        project.documents.insert(
            "ui/settings_view.hks".into(),
            ScriptDocument::from_source(
                "ui/settings_view.hks".into(),
                "global fn view() -> UiNode {\n    let seen = profile.read<Bool>(\"ui/seen_tips\") ?: false\n    canvas {}\n}\n"
                    .into(),
                false,
            ),
        );
        project.sync_authoring_index();
        let keys = collect_project_profile_keys(&project);
        assert!(keys.iter().any(|(k, _)| k == "story_flag"));
        assert!(
            keys.iter().any(|(k, _)| k == "ui/seen_tips"),
            "profile keys in ui/*.hks must be discovered by AuthoringIndex"
        );
    }

    // 5. ProjectFnCall renders signature-derived typed parameter rows without raw Callee box
    //    and never rewrites a project function call to `profile.write`.
    {
        let src = "fn markFlag(key: String, active: Bool) {\n    profile.write(key, active)\n}\nmarkFlag(\"cleared\", false)\n";
        let mut project = make_single_script_project(src);
        let call_idx = project.documents["startup.hks"]
            .commands
            .iter()
            .position(|c| {
                matches!(&c.fields, CommandFields::Invoke(_)) && c.summary.contains("markFlag")
            })
            .expect("markFlag call command");
        project.selected_command = Some(call_idx);

        let mut state = InspectorState::default();
        let item = project.selected_command_item().unwrap().clone();
        state.draft = Some(item.fields.clone());
        let ctx = project.semantic_context("startup.hks");
        state.semantic_draft = crate::model::command_list::semantic::semantic_statement_at(
            &ctx,
            &project.documents["startup.hks"].source,
            item.span.start,
        );

        let (hdr, form) = build_command_inspector_schema(
            &item,
            state.draft.as_ref().unwrap(),
            state.semantic_draft.as_ref(),
            &state,
            &project,
        );
        assert_eq!(hdr.title, "Project Function");
        let labels: Vec<&str> = form
            .sections
            .iter()
            .flat_map(|s| &s.rows)
            .map(|r| r.label.as_str())
            .collect();
        assert!(labels.contains(&"key (String)"));
        assert!(labels.contains(&"active (Bool)"));
        assert!(!labels.contains(&"Callee"));
        assert!(
            !form
                .sections
                .iter()
                .flat_map(|s| &s.rows)
                .any(|r| r.key == InspectorField::CompletionAwait),
            "Unit-returning ProjectFn must not expose .await()"
        );

        let out = apply_property_edit(
            InspectorField::ProjectFnParam(1),
            PropertyEdit::Select("true".into()),
            &mut state,
            &mut project,
        );
        assert_eq!(out, ApplyOutcome::AppliedInPlace);
        assert!(
            project.documents["startup.hks"]
                .source
                .ends_with("markFlag(\"cleared\", true)\n"),
            "got: {}",
            project.documents["startup.hks"].source
        );
    }

    // 6. Synchronous `Unit` engine operations expose neither `.await()` nor `can_split_deferred`.
    for snippet in [
        "profile.write(\"k\", true)\n",
        "storage.save(\"slot_1\")\n",
        "ui.set(.dialogue, @ui.dialogue.view)\n",
        "printer.clear()\n",
        "story.markScene()\n",
    ] {
        let project = make_single_script_project(snippet);
        let item = project.selected_command_item().unwrap();
        assert!(
            !can_split_deferred(item),
            "Unit operation `{snippet}` must not allow Split Deferred Await"
        );
        let state = InspectorState {
            draft: Some(item.fields.clone()),
            ..default()
        };
        let (_hdr, form) =
            build_command_inspector_schema(item, &item.fields, None, &state, &project);
        assert!(
            !form
                .sections
                .iter()
                .flat_map(|s| &s.rows)
                .any(|r| r.key == InspectorField::CompletionAwait),
            "Unit operation `{snippet}` must not expose .await() toggle"
        );
    }
}

#[test]
fn escape_inside_condition_popout_dismisses_dropdown_before_closing_modal() {
    let project = make_single_script_project("if cleared {\n    \"Narrator\": \"Hi\"\n}\n");
    let mut app = App::new();
    app.add_plugins((EditorWidgetsPlugin, InspectorPlugin))
        .insert_resource(project)
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .add_message::<RequestRedraw>();

    let modal_root = app
        .world_mut()
        .spawn((
            Node {
                display: Display::None,
                ..default()
            },
            ZIndex(120),
            ConditionPopoutModalRoot,
            DialogShell {
                host: DialogHost::InWindow,
                open: false,
                close_on_backdrop: true,
                close_on_escape: true,
            },
        ))
        .observe(
            |ev: On<crate::ui::widgets::DialogCloseRequested>,
             mut st: ResMut<InspectorState>,
             mut q: Query<(&mut DialogShell, &mut Node), With<ConditionPopoutModalRoot>>| {
                st.condition_popout_open = false;
                if let Ok((mut s, mut n)) = q.get_mut(ev.entity) {
                    s.open = false;
                    n.display = Display::None;
                }
            },
        )
        .id();
    let anchor = app.world_mut().spawn(Node::default()).id();

    // Open ConditionPopoutModalRoot.
    {
        let mut st = app.world_mut().resource_mut::<InspectorState>();
        st.draft = Some(CommandFields::If {
            condition: "cleared".into(),
            is_else_if: false,
            has_else: false,
        });
        st.condition_popout_open = true;
    }
    app.update();
    assert!(app.world().get::<DialogShell>(modal_root).unwrap().open);

    // Spawn a dropdown overlay inside the open Condition Popout modal.
    spawn_dropdown_overlay(
        app.world_mut(),
        anchor,
        DropdownSpec {
            options: vec![WidgetDropdownOption {
                id: "cleared".into(),
                label: "cleared".into(),
                ..default()
            }],
            ..default()
        },
    );
    assert_eq!(app.world().resource::<OverlayStack>().entries.len(), 1);

    let press_escape = |app: &mut App| {
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::Escape);
        app.update();
        let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
        keys.clear_just_pressed(KeyCode::Escape);
        keys.release(KeyCode::Escape);
    };

    // 1st Escape dismisses ONLY the dropdown overlay; ConditionPopoutModalRoot stays open!
    press_escape(&mut app);
    assert!(app.world().resource::<OverlayStack>().entries.is_empty());
    assert!(app.world().resource::<InspectorState>().condition_popout_open);
    assert!(app.world().get::<DialogShell>(modal_root).unwrap().open);

    // 2nd Escape closes ConditionPopoutModalRoot!
    press_escape(&mut app);
    assert!(!app.world().resource::<InspectorState>().condition_popout_open);
    assert!(!app.world().get::<DialogShell>(modal_root).unwrap().open);
}

#[test]
fn out_of_range_audio_volume_draft_is_rejected_and_never_written_to_hks() {
    use bevy::clipboard::Clipboard;
    use bevy::input_focus::{FocusCause, InputFocus};
    use bevy::text::{EditableText, FontCx, LayoutCx, apply_text_edits};
    use bevy::ecs::system::RunSystemOnce;

    let initial_src = "bgm(\"theme\").volume(1.0)\n";
    let mut project = make_single_script_project(initial_src);
    let mut state = InspectorState {
        draft: project.selected_command_item().map(|c| c.fields.clone()),
        ..default()
    };

    // 1. Direct `apply_property_edit` defense-in-depth (§7.2): out-of-range literals `5.0` and `-0.5`
    //    must be rejected with `ApplyOutcome::ValidationOnly` and NEVER written into `.hks`!
    let out_high = apply::apply_property_edit(
        InspectorField::AudioVolume,
        PropertyEdit::Text("5.0".into()),
        &mut state,
        &mut project,
    );
    assert_eq!(out_high, ApplyOutcome::ValidationOnly);
    assert_eq!(project.documents["startup.hks"].source, initial_src);
    assert!(matches!(
        state.invalid_drafts.get(&InspectorField::AudioVolume),
        Some((raw, ValidationState::Error(_))) if raw == "5.0"
    ));

    let out_neg = apply::apply_property_edit(
        InspectorField::AudioVolume,
        PropertyEdit::Text("-0.5".into()),
        &mut state,
        &mut project,
    );
    assert_eq!(out_neg, ApplyOutcome::ValidationOnly);
    assert_eq!(project.documents["startup.hks"].source, initial_src);

    // Negative duration literal `-2s` on `AudioDuration` is also rejected and never written to `.hks`.
    let out_neg_dur = apply::apply_property_edit(
        InspectorField::AudioDuration,
        PropertyEdit::Text("-2s".into()),
        &mut state,
        &mut project,
    );
    assert_eq!(out_neg_dur, ApplyOutcome::ValidationOnly);
    assert_eq!(project.documents["startup.hks"].source, initial_src);

    // Valid in-range volume `1.5` (`0.0..=2.0`) applies cleanly.
    let out_valid = apply::apply_property_edit(
        InspectorField::AudioVolume,
        PropertyEdit::Text("1.5".into()),
        &mut state,
        &mut project,
    );
    assert_eq!(out_valid, ApplyOutcome::AppliedInPlace);
    assert_eq!(
        project.documents["startup.hks"].source,
        "bgm(\"theme\").volume(1.5)\n"
    );

    // 2. End-to-end mounted Inspector widget path: typing `5.0` into the `AudioVolume` scalar input
    //    is blocked at `property_input::scalar_draft_changed` and never touches `.hks`!
    let mut app = App::new();
    app.add_plugins((
        TaskPoolPlugin::default(),
        bevy::asset::AssetPlugin::default(),
        bevy::scene::ScenePlugin,
        EditorWidgetsPlugin,
        InspectorPlugin,
    ))
    .init_asset::<Font>()
    .insert_resource(make_single_script_project(initial_src))
    .init_resource::<ButtonInput<KeyCode>>()
    .init_resource::<ButtonInput<MouseButton>>()
    .init_resource::<FontCx>()
    .init_resource::<LayoutCx>()
    .init_resource::<Clipboard>()
    .add_message::<RequestRedraw>();
    app.world_mut().register_component::<Window>();
    app.world_mut()
        .spawn((InspectorScrollArea, ScrollPosition::default()));
    app.world_mut().spawn((InspectorBody, Node::default()));
    app.update();

    let vol_input = app
        .world_mut()
        .query_filtered::<(Entity, &crate::ui::widgets::PropertyBinding<InspectorField>), With<EditableText>>()
        .iter(app.world())
        .find(|(_, b)| b.key == InspectorField::AudioVolume)
        .expect("AudioVolume scalar input mounted")
        .0;
    app.world_mut()
        .resource_mut::<InputFocus>()
        .set(vol_input, FocusCause::Navigated);
    app.world_mut()
        .get_mut::<EditableText>(vol_input)
        .unwrap()
        .editor_mut()
        .set_text("5.0");
    app.world_mut().run_system_once(apply_text_edits).unwrap();
    app.update();

    assert_eq!(
        app.world().resource::<EditorProject>().documents["startup.hks"].source,
        initial_src,
        "out-of-bounds scalar draft `5.0` must never be written to `.hks` source"
    );
}

#[test]
fn digit_leading_hks_expression_is_accepted_while_out_of_range_literal_is_rejected() {
    // 1. Pure classification: ONLY whole-draft (optionally signed / unit-suffixed) literals are
    //    numeric; digit-leading HKS expressions are routed to expression validation.
    for literal in ["1", "1.5", "-0.5", "+2", ".5", "1e-3", "1e", "-", ".", "500ms", "2s", "12px", "50%"] {
        assert!(
            apply::numeric_literal_draft_body(literal).is_some(),
            "`{literal}` must classify as a numeric literal draft"
        );
    }
    for expr in ["1.0 * gain", "0.5 + boost", "2 - x", "1.0*gain", "3 * (a + 1)", "gain", "-gain"] {
        assert!(
            apply::numeric_literal_draft_body(expr).is_none(),
            "`{expr}` must NOT classify as a numeric literal draft"
        );
    }
    assert_eq!(apply::numeric_literal_draft_body("500ms"), Some("500"));

    let initial_src = "bgm(\"theme\").volume(1.0)\n";
    let mut project = make_single_script_project(initial_src);
    let mut state = InspectorState {
        draft: project.selected_command_item().map(|c| c.fields.clone()),
        ..default()
    };

    // 2. Out-of-range literal `2.5` (bounds `0.0..=2.0`) is rejected and never written to `.hks`.
    let out_of_range = apply::apply_property_edit(
        InspectorField::AudioVolume,
        PropertyEdit::Text("2.5".into()),
        &mut state,
        &mut project,
    );
    assert_eq!(out_of_range, ApplyOutcome::ValidationOnly);
    assert_eq!(project.documents["startup.hks"].source, initial_src);
    assert!(matches!(
        state.invalid_drafts.get(&InspectorField::AudioVolume),
        Some((raw, ValidationState::Error(_))) if raw == "2.5"
    ));

    // 3. Valid digit-leading HKS expression `1.0 * gain` passes HKS expression validation.
    let expr_outcome = apply::apply_property_edit(
        InspectorField::AudioVolume,
        PropertyEdit::Text("1.0 * gain".into()),
        &mut state,
        &mut project,
    );
    assert_ne!(
        expr_outcome,
        ApplyOutcome::ValidationOnly,
        "digit-leading HKS expression `1.0 * gain` must not be rejected as a malformed number"
    );
    assert!(!state.invalid_drafts.contains_key(&InspectorField::AudioVolume));
    assert!(
        project.documents["startup.hks"].source.contains("1.0 * gain"),
        "expression must be written into `.hks`, got: {}",
        project.documents["startup.hks"].source
    );

    // 4. `0.5 + boost` is likewise accepted.
    let expr2 = apply::apply_property_edit(
        InspectorField::AudioVolume,
        PropertyEdit::Text("0.5 + boost".into()),
        &mut state,
        &mut project,
    );
    assert_ne!(expr2, ApplyOutcome::ValidationOnly);
    assert!(project.documents["startup.hks"].source.contains("0.5 + boost"));

    // 5. A syntactically broken digit-leading draft is still rejected by HKS expression validation.
    let src_before = project.documents["startup.hks"].source.clone();
    let broken = apply::apply_property_edit(
        InspectorField::AudioVolume,
        PropertyEdit::Text("1.0 * ".into()),
        &mut state,
        &mut project,
    );
    assert_eq!(broken, ApplyOutcome::ValidationOnly);
    assert_eq!(project.documents["startup.hks"].source, src_before);

    // 6. Out-of-range negative literal is still rejected after expressions were accepted.
    let neg = apply::apply_property_edit(
        InspectorField::AudioVolume,
        PropertyEdit::Text("-1".into()),
        &mut state,
        &mut project,
    );
    assert_eq!(neg, ApplyOutcome::ValidationOnly);
    assert_eq!(project.documents["startup.hks"].source, src_before);
}
