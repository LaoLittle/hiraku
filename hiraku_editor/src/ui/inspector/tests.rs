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
        ("UiMountBuilder", "let h = ui.mount(@ui.hud.view, ())"),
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

#[test]
fn rgba_expression_channels_are_classified_via_hks_ast_and_write_protected_across_wheel_hex_and_quick_pick() {
    use crate::ui::widgets::{ColorPanelChange, ColorPanelPopover, PetalsColorSwatch};
    use bevy::ui_widgets::Activate;

    // 0. HKS AST classifier distinguishes numeric literals from identifiers (including `inf` / `NaN`),
    //    function calls (`calculateAlpha()`), binary ops (`a * 0.5`), and member accesses (`theme.alpha`).
    assert_eq!(
        classify_rgba_channel_arg("255"),
        RgbaChannelKind::Literal {
            value: 255.0,
            is_float_syntax: false,
        }
    );
    assert_eq!(
        classify_rgba_channel_arg("0.5"),
        RgbaChannelKind::Literal {
            value: 0.5,
            is_float_syntax: true,
        }
    );
    for expr in ["fadeAlpha", "calculateAlpha()", "a * 0.5", "theme.alpha", "inf", "NaN"] {
        assert_eq!(
            classify_rgba_channel_arg(expr),
            RgbaChannelKind::Expression(expr.to_string()),
            "`{expr}` must be classified as a write-protected HKS expression, not a literal"
        );
    }

    // `.color(255, 128, 64, theme.alpha)` must NOT misclassify `theme.alpha`'s dot as float syntax!
    let member_color_args = vec![
        "255".to_string(),
        "128".to_string(),
        "64".to_string(),
        "theme.alpha".to_string(),
    ];
    let member_color_spec = rgba_channel_spec("color", &member_color_args).unwrap();
    assert!(member_color_spec.is_byte_range);
    assert_eq!(
        rgba_writable_channel_mask(member_color_spec, &member_color_args),
        RGBA_CHANNEL_MASK_RGB
    );

    // 1. `.tint(255, 128, 64, fadeAlpha)`:
    //    HSV wheel scrub + commit, Hex paste, QuickPick chip, and direct channel edits MUST preserve `fadeAlpha` byte-for-byte!
    {
        let initial_src = "let fadeAlpha = 200\nbg(\"bg/default\").tint(255, 128, 64, /* driver */ fadeAlpha)\n";
        let mut project = make_single_script_project(initial_src);
        project.selected_command = Some(1);
        let mut app = setup_inspector_test_app(project);
        app.update();

        // Form validation must be `Valid` (never flagging `fadeAlpha` as `"Expected an integer"`).
        {
            let proj = app.world().resource::<EditorProject>();
            let st = app.world().resource::<InspectorState>();
            let item = proj.selected_command_item().unwrap();
            let (_hdr, form) = build_command_inspector_schema(
                item,
                st.draft.as_ref().unwrap(),
                st.semantic_draft.as_ref(),
                st,
                proj,
            );
            let tint_row = form
                .sections
                .iter()
                .flat_map(|s| &s.rows)
                .find(|r| {
                    matches!(
                        r.key,
                        InspectorField::FluentModifierArg {
                            mod_index: 0,
                            arg_index: 0,
                        }
                    )
                })
                .expect("tint RgbaColorField row");
            assert_eq!(tint_row.state.validation, ValidationState::Valid);
            assert!(matches!(
                tint_row.control,
                PropertyControl::RgbaColorField {
                    channel_mask: RGBA_CHANNEL_MASK_RGB,
                    ..
                }
            ));
        }

        // Open ColorPanelPopover and scrub + commit HSV wheel (even with alpha = 0.25 in event!).
        let swatch = app
            .world_mut()
            .query_filtered::<Entity, With<PetalsColorSwatch>>()
            .single(app.world())
            .expect("swatch mounted");
        app.world_mut().trigger(Activate { entity: swatch });
        app.world_mut().flush();
        let popover = *app
            .world_mut()
            .query::<&ColorPanelPopover>()
            .single(app.world())
            .expect("ColorPanelPopover mounted");

        app.world_mut().trigger(ColorPanelChange {
            entity: popover.color_panel,
            rgba: [0.0, 1.0, 0.5, 0.1],
            committed: false,
            ..Default::default()
        });
        app.update();
        app.world_mut().trigger(ColorPanelChange {
            entity: popover.color_panel,
            rgba: [16.0 / 255.0, 96.0 / 255.0, 224.0 / 255.0, 0.25],
            committed: true,
            ..Default::default()
        });
        app.update();

        assert_eq!(
            app.world().resource::<EditorProject>().documents["startup.hks"].source,
            "let fadeAlpha = 200\nbg(\"bg/default\").tint(16, 96, 224, /* driver */ fadeAlpha)\n",
            "HSV color wheel scrub/commit must preserve `/* driver */ fadeAlpha` byte-for-byte"
        );

        // Now test QuickPick (`"#FFA673FF"`), Hex paste (`PropertyEdit::Text("#204080AA")`),
        // and attempted locked-channel edit (`PropertyEdit::RgbaChannel { index: 3, text: "99" }`).
        let mut proj = app
            .world_mut()
            .remove_resource::<EditorProject>()
            .expect("project");
        let mut st = InspectorState {
            draft: proj.selected_command_item().map(|c| c.fields.clone()),
            ..default()
        };
        let tint_key = InspectorField::FluentModifierArg {
            mod_index: 0,
            arg_index: 0,
        };

        assert_eq!(
            apply_property_edit(
                tint_key.clone(),
                PropertyEdit::QuickPick("#FFA673FF".into()),
                &mut st,
                &mut proj,
            ),
            ApplyOutcome::AppliedInPlace
        );
        assert_eq!(
            proj.documents["startup.hks"].source,
            "let fadeAlpha = 200\nbg(\"bg/default\").tint(255, 166, 115, /* driver */ fadeAlpha)\n",
            "QuickPick preset must update RGB literals while keeping `fadeAlpha` intact"
        );

        assert_eq!(
            apply_property_edit(
                tint_key.clone(),
                PropertyEdit::Text("#204080AA".into()),
                &mut st,
                &mut proj,
            ),
            ApplyOutcome::AppliedInPlace
        );
        assert_eq!(
            proj.documents["startup.hks"].source,
            "let fadeAlpha = 200\nbg(\"bg/default\").tint(32, 64, 128, /* driver */ fadeAlpha)\n",
            "Hex paste must update RGB literals while keeping `fadeAlpha` intact"
        );

        assert_eq!(
            apply_property_edit(
                tint_key,
                PropertyEdit::RgbaChannel {
                    index: 3,
                    text: "99".into(),
                },
                &mut st,
                &mut proj,
            ),
            ApplyOutcome::NoOp,
            "locked expression channel must reject scalar channel overwrite"
        );
        assert_eq!(
            proj.documents["startup.hks"].source,
            "let fadeAlpha = 200\nbg(\"bg/default\").tint(32, 64, 128, /* driver */ fadeAlpha)\n"
        );
    }

    // 2. `.tint(r, 128, b, a)` — ONLY channel 1 (green literal `128`) is writable (`RGBA_CHANNEL_MASK_G`);
    //    color wheel (`RgbaPreset`), Hex paste, and QuickPick MUST only patch green and preserve `r`, `b`, `a`!
    //    Also test `calculateAlpha()`, `a * 0.5`, and `.colorGrade(...)` trailing params + comments.
    {
        let src = "let r = 10\nlet b = 30\nlet a = 240\nbg(\"bg/default\").tint(r, 128, b, a)\n";
        let mut proj = make_single_script_project(src);
        proj.selected_command = Some(3);
        let mut st = InspectorState {
            draft: proj.selected_command_item().map(|c| c.fields.clone()),
            ..default()
        };
        let key = InspectorField::FluentModifierArg {
            mod_index: 0,
            arg_index: 0,
        };
        let args = vec!["r".into(), "128".into(), "b".into(), "a".into()];
        let spec = rgba_channel_spec("tint", &args).unwrap();
        assert_eq!(rgba_writable_channel_mask(spec, &args), RGBA_CHANNEL_MASK_G);
        let full_args = vec!["1".into(), "2".into(), "3".into(), "4".into()];
        assert_eq!(
            rgba_writable_channel_mask(spec, &full_args),
            RGBA_CHANNEL_MASK_RGBA
        );

        // Color wheel scrub/commit (`RgbaPreset`):
        assert_eq!(
            apply_property_edit(
                key.clone(),
                PropertyEdit::RgbaPreset([0.9, 200.0 / 255.0, 0.1, 0.5]),
                &mut st,
                &mut proj,
            ),
            ApplyOutcome::AppliedInPlace
        );
        assert_eq!(
            proj.documents["startup.hks"].source,
            "let r = 10\nlet b = 30\nlet a = 240\nbg(\"bg/default\").tint(r, 200, b, a)\n"
        );

        // Hex paste (`#114488CC` -> green = `0x44` = `68`):
        assert_eq!(
            apply_property_edit(
                key.clone(),
                PropertyEdit::Text("#114488CC".into()),
                &mut st,
                &mut proj,
            ),
            ApplyOutcome::AppliedInPlace
        );
        assert_eq!(
            proj.documents["startup.hks"].source,
            "let r = 10\nlet b = 30\nlet a = 240\nbg(\"bg/default\").tint(r, 68, b, a)\n"
        );

        // QuickPick (`#FFA673FF` -> green = `0xA6` = `166`):
        assert_eq!(
            apply_property_edit(
                key,
                PropertyEdit::QuickPick("#FFA673FF".into()),
                &mut st,
                &mut proj,
            ),
            ApplyOutcome::AppliedInPlace
        );
        assert_eq!(
            proj.documents["startup.hks"].source,
            "let r = 10\nlet b = 30\nlet a = 240\nbg(\"bg/default\").tint(r, 166, b, a)\n"
        );
    }

    // 3. `.colorGrade(255, 128, 64, calculateAlpha(), /* bright */ 0.15, 0.85)` preserves
    //    `calculateAlpha()`, `/* bright */`, `0.15`, and `0.85` byte-for-byte!
    {
        let src = "fn calculateAlpha() -> Int { 200 }\nchar(\"Hero\").colorGrade(255, 128, 64, calculateAlpha(), /* bright */ 0.15, 0.85)\n";
        let mut proj = make_single_script_project(src);
        let cg_idx = proj.documents["startup.hks"]
            .commands
            .iter()
            .position(|c| c.raw_source.contains("colorGrade"))
            .expect("colorGrade command");
        proj.selected_command = Some(cg_idx);
        let mut st = InspectorState {
            draft: proj.selected_command_item().map(|c| c.fields.clone()),
            ..default()
        };
        let key = InspectorField::FluentModifierArg {
            mod_index: 0,
            arg_index: 0,
        };
        assert_eq!(
            apply_property_edit(
                key,
                PropertyEdit::QuickPick("#596B9EFF".into()),
                &mut st,
                &mut proj,
            ),
            ApplyOutcome::AppliedInPlace
        );
        assert_eq!(
            proj.documents["startup.hks"].source,
            "fn calculateAlpha() -> Int { 200 }\nchar(\"Hero\").colorGrade(89, 107, 158, calculateAlpha(), /* bright */ 0.15, 0.85)\n"
        );
    }
}

#[test]
fn schema_driven_color_composite_has_zero_hardcoded_method_name_table() {
    let mut project = EditorProject::load_embedded_demo();
    project.documents.insert(
        "custom_fx.hks".to_string(),
        ScriptDocument::from_source(
            "custom_fx.hks".to_string(),
            r#"
@:colorSlice(id: "aura", label: "Aura Color", start: 1, channels: 4, space: .srgb, encoding: .float01, alpha: true)
global fn pulseAura(
    label: String,
    r: Float,
    g: Float,
    b: Float,
    a: Float = 1.0,
) {
}

@:colorSlice(id: "rim", label: "Rim Color", start: 0, channels: 3, space: .srgb, encoding: .byte255, alpha: false)
global fn strobeRim(
    r: Int,
    g: Int,
    b: Int,
) {
}

global fn customTintNumbers(r: Int, g: Int, b: Int, a: Int) {
}
"#
            .to_string(),
            false,
        ),
    );
    project.documents.insert(
        "startup.hks".to_string(),
        ScriptDocument::from_source(
            "startup.hks".to_string(),
            "@custom_fx.pulseAura(\"hero\", 0.2, 0.5, 0.9, 1.0)\n".to_string(),
            false,
        ),
    );
    project.active_tab = Some("startup.hks".to_string());
    project.sync_authoring_index();

    // 1. User `global fn` with `@:colorSlice(.rgba, .srgb, .float01)` starting at param 1 resolves
    //    purely from `ArgProjection::Composite`!
    let aura_args = vec![
        "\"hero\"".into(),
        "0.2".into(),
        "0.5".into(),
        "0.9".into(),
        "1.0".into(),
    ];
    let aura_spec = super::schema::rgba_channel_spec_with_context(
        Some(&project),
        None,
        "@custom_fx.pulseAura",
        &aura_args,
    )
    .expect("expected schema-driven color spec for @custom_fx.pulseAura");
    assert_eq!(aura_spec.start_arg, 1);
    assert!(aura_spec.has_alpha);
    assert!(!aura_spec.is_byte_range);

    // 2. User `global fn` with 3-channel `@:colorSlice(.rgb, .srgb, .byte255)` resolves `Byte255` without alpha.
    let rim_args = vec!["255".into(), "120".into(), "32".into()];
    let rim_spec = super::schema::rgba_channel_spec_with_context(
        Some(&project),
        None,
        "@custom_fx.strobeRim",
        &rim_args,
    )
    .expect("expected schema-driven color spec for @custom_fx.strobeRim");
    assert_eq!(rim_spec.start_arg, 0);
    assert!(!rim_spec.has_alpha);
    assert!(rim_spec.is_byte_range);

    // 3. Unannotated 4-Int function (even with `Tint` in its name!) does NOT resolve as a color composite.
    let plain_args = vec!["255".into(), "128".into(), "64".into(), "255".into()];
    assert!(
        super::schema::rgba_channel_spec_with_context(
            Some(&project),
            None,
            "@custom_fx.customTintNumbers",
            &plain_args,
        )
        .is_none()
    );
}

#[test]
fn live_command_inspector_mounts_user_global_fn_with_range_asset_colorslice_default_and_revert() {
    use crate::ui::universal_inspector::{
        CatalogPickerDropdownTrigger, UniversalInvocationHeader, UniversalRowChromeState,
    };
    use bevy::ui_widgets::Activate;
    use hiraku_petals::{
        ColorChannelDriverBadge, ColorPanelChange, ColorPanelPopover, FormRow, FormRowRevertButton,
        PetalsColorSwatch, ScalarInputConfig,
    };

    let mut project = EditorProject::load_embedded_demo();
    project.assets.engine_catalog.sfx.push(
        hiraku_engine::authoring::ProjectAssetEntry {
            id: "sfx/click".into(),
            source_path: "audio/sfx/click.wav".into(),
        },
    );
    project.assets.rebuild_lookup_indices();
    project.assets_revision = project.assets_revision.wrapping_add(1);
    let valid_sfx = "sfx/click".to_string();

    project.documents.insert(
        "fx.hks".to_string(),
        ScriptDocument::from_source(
            "fx.hks".to_string(),
            r#"
/// Triggers a stylized stinger flash with sound and RGBA aura.
@:colorSlice(id: "aura", label: "Aura", start: 2, channels: 4, space: .srgb, encoding: .byte255, alpha: true)
global fn triggerStinger(
    @:asset(.sfx) cue: String,
    @:range(0.0, 2.0, soft: (0.0, 1.0), step: 0.05) intensity: Float = 0.5,
    r: Int = 255,
    g: Int = 200,
    b: Int = 120,
    a: Int = 255,
    tag: String = "burst",
) {
}
"#
            .to_string(),
            false,
        ),
    );
    let initial_startup = format!(
        "let fadeAlpha = 180\n@fx.triggerStinger(\"{valid_sfx}\", 0.75, 255, 128, 64, /* keep */ fadeAlpha, \"spark\")\n"
    );
    let mut startup_doc =
        ScriptDocument::from_source("startup.hks".to_string(), initial_startup.clone(), false);
    startup_doc.ensure_parsed();
    project.documents.insert("startup.hks".to_string(), startup_doc);
    project.open_tabs = vec!["startup.hks".to_string(), "fx.hks".to_string()];
    project.active_tab = Some("startup.hks".to_string());
    project.selected_command = Some(1);
    project.sync_authoring_index();

    let mut app = setup_inspector_test_app(project);
    app.update();

    // 1. `InvocationInspector` mounted in `InspectorUniversalRoot` for user `@fx.triggerStinger`:
    //    - `UniversalInvocationHeader` present;
    //    - Single-row `CatalogPickerDropdownTrigger` populated with project SFX assets;
    //    - `@:range(0.0, 1.0, hardMax: 2.0)` `ScalarInputConfig` mounted for `intensity`;
    //    - `PetalsColorSwatch` + locked `ColorChannelDriverBadge` for `fadeAlpha` mounted!
    {
        let w = app.world();
        let header_count = w
            .iter_entities()
            .filter(|e| e.contains::<UniversalInvocationHeader>())
            .count();
        assert_eq!(header_count, 1, "expected mounted UniversalInvocationHeader");

        let picker_trigger = w
            .iter_entities()
            .find_map(|e| e.get::<CatalogPickerDropdownTrigger>())
            .expect("expected single-row CatalogPickerDropdownTrigger for @:asset(.sfx)");
        assert!(
            !picker_trigger.options.is_empty(),
            "expected project SFX catalog options on @:asset(.sfx) picker"
        );

        let has_range_scalar = w
            .iter_entities()
            .filter_map(|e| e.get::<ScalarInputConfig>())
            .any(|cfg| {
                cfg.soft_min == Some(0.0)
                    && cfg.soft_max == Some(1.0)
                    && cfg.hard_max == Some(2.0)
            });
        assert!(
            has_range_scalar,
            "expected PetalsScalarInput configured with @:range(0.0, 1.0, hardMax: 2.0)"
        );

        let driver_badges: Vec<&ColorChannelDriverBadge> = w
            .iter_entities()
            .filter_map(|e| e.get::<ColorChannelDriverBadge>())
            .collect();
        assert_eq!(driver_badges.len(), 1);
        assert_eq!(driver_badges[0].channel, 3);
        assert_eq!(driver_badges[0].expression, "fadeAlpha");
    }

    // 2. Open `ColorPanelPopover` on user `@:colorSlice` swatch, scrub + commit RGB channels:
    //    updates RGB while preserving `/* keep */ fadeAlpha` byte-for-byte!
    let swatch = app
        .world_mut()
        .query_filtered::<Entity, With<PetalsColorSwatch>>()
        .single(app.world())
        .expect("user @:colorSlice PetalsColorSwatch mounted");
    app.world_mut().trigger(Activate { entity: swatch });
    app.world_mut().flush();
    let popover = *app
        .world_mut()
        .query::<&ColorPanelPopover>()
        .single(app.world())
        .expect("ColorPanelPopover mounted for user @:colorSlice");

    app.world_mut().trigger(ColorPanelChange {
        entity: popover.color_panel,
        rgba: [32.0 / 255.0, 144.0 / 255.0, 240.0 / 255.0, 0.1],
        committed: false,
        ..Default::default()
    });
    app.update();
    app.world_mut().trigger(ColorPanelChange {
        entity: popover.color_panel,
        rgba: [32.0 / 255.0, 144.0 / 255.0, 240.0 / 255.0, 0.1],
        committed: true,
        ..Default::default()
    });
    app.update();

    assert_eq!(
        app.world().resource::<EditorProject>().documents["startup.hks"].source,
        format!(
            "let fadeAlpha = 180\n@fx.triggerStinger(\"{valid_sfx}\", 0.75, 32, 144, 240, /* keep */ fadeAlpha, \"spark\")\n"
        )
    );

    // 3. Click `Revert` (`↺`) on `intensity` (`= 0.5` middle parameter):
    //    `PropertySession` + `HksSourceBackend` omits `0.75` and automatically names shifted
    //    trailing positional arguments (`r:`, `g:`, `b:`, `a:`, `tag:`) so call semantics stay 100% intact!
    let intensity_revert_btn = app
        .world_mut()
        .query::<(&FormRow, &UniversalRowChromeState)>()
        .iter(app.world())
        .find(|(form_row, _)| {
            app.world()
                .get::<Text>(form_row.label)
                .is_some_and(|t| t.0 == "Intensity")
        })
        .and_then(|(_, chrome)| chrome.revert_button)
        .expect("Revert button mounted on overridden `intensity` row");
    assert!(
        app.world()
            .get::<FormRowRevertButton>(intensity_revert_btn)
            .is_some()
    );
    app.world_mut().trigger(Activate {
        entity: intensity_revert_btn,
    });
    app.update();

    let after_revert = app.world().resource::<EditorProject>().documents["startup.hks"]
        .source
        .clone();
    assert_eq!(
        after_revert,
        format!(
            "let fadeAlpha = 180\n@fx.triggerStinger(\"{valid_sfx}\", r: 32, g: 144, b: 240, /* keep */ a: fadeAlpha, tag: \"spark\")\n"
        )
    );

    // 4. Undo steps cleanly back through both the Revert and the Color scrub!
    assert!(app.world_mut().resource_mut::<EditorProject>().undo_active());
    assert!(app.world_mut().resource_mut::<EditorProject>().undo_active());
    assert_eq!(
        app.world().resource::<EditorProject>().documents["startup.hks"].source,
        initial_startup
    );
}

#[test]
fn live_command_inspector_story_with_input_preserves_driven_fields_comments_and_empty_containers() {
    use crate::model::command_list::semantic::ScopedCommand;
    use crate::ui::universal_inspector::{UniversalDrivenInput, UniversalStatementHeader};

    let initial_src = "let isCutscene = true\nstory.withInput(.{\n    // preserve policy comment\n    enabled: !isCutscene,\n    permissions: .{ advance: false },\n}) {\n    \"Akari\": \"Hold on!\"\n}\n";
    let mut project = make_single_script_project(initial_src);
    project.selected_command = Some(1);

    // 1. Mixed literal + `Driven` expression (`enabled: !isCutscene`) parses as structured
    //    `ScopedCommand::WithInput` (never degrading to `ScopedCommand::Custom` or whole-record `RawExpr`)!
    let selected_item = project.selected_command_item().expect("selected withInput");
    match &selected_item.fields {
        CommandFields::ScopedBlock(ScopedCommand::WithInput { patch }) => {
            assert_eq!(
                patch.driven_fields.get("enabled").map(String::as_str),
                Some("!isCutscene")
            );
            assert_eq!(
                patch.permissions.as_ref().and_then(|p| p.advance),
                Some(false)
            );
        }
        other => panic!("expected structured ScopedCommand::WithInput, got {other:?}"),
    }

    // 2. Mounting in Bevy ECS renders `StatementFrame` (`BlockWrapper` via `CallableRole::TrailingBody`)
    //    with `UniversalDrivenInput` displaying `!isCutscene` for `enabled`!
    let mut app = setup_inspector_test_app(project);
    app.update();
    {
        let w = app.world();
        let stmt_hdr = w
            .iter_entities()
            .find_map(|e| e.get::<UniversalStatementHeader>())
            .expect("expected mounted StatementFrame BlockWrapper header for story.withInput");
        assert_eq!(stmt_hdr.construct_tag, "scope{}");

        let has_driven_enabled = w
            .iter_entities()
            .any(|e| e.contains::<UniversalDrivenInput>());
        assert!(
            has_driven_enabled,
            "expected UniversalDrivenInput for `enabled: !isCutscene`"
        );
    }

    // 3. Edit `permissions.pause = Some(false)` via Command Inspector:
    //    patches `permissions: .{ ... }` losslessly via `PropertySession` + `HksSourceBackend`,
    //    preserving `// preserve policy comment` and `enabled: !isCutscene` byte-for-byte!
    let mut proj = app
        .world_mut()
        .remove_resource::<EditorProject>()
        .expect("project");
    let mut st = app
        .world_mut()
        .remove_resource::<InspectorState>()
        .expect("inspector state");

    assert_eq!(
        apply_property_edit(
            InspectorField::ScopedInputPatchToggle(InputPatchField::PermPause),
            PropertyEdit::Select("false".into()),
            &mut st,
            &mut proj,
        ),
        ApplyOutcome::AppliedInPlace
    );
    let after_pause = proj.documents["startup.hks"].source.clone();
    assert!(
        after_pause.contains("// preserve policy comment"),
        "must preserve `//` comment inside `.{{ ... }}`, got:\n{after_pause}"
    );
    assert!(
        after_pause.contains("enabled: !isCutscene"),
        "must preserve sibling Driven field `enabled: !isCutscene`, got:\n{after_pause}"
    );
    assert!(
        after_pause.contains("advance: false") && after_pause.contains("pause: false"),
        "must insert `pause: false` alongside `advance: false`, got:\n{after_pause}"
    );

    // 4. Revert `permissions.pause` (`None`) and `permissions.advance` (`None`):
    //    `EmptyContainerPolicy::Preserve` on `permissions` keeps `permissions: .{}` intact!
    assert_eq!(
        apply_property_edit(
            InspectorField::ScopedInputPatchToggle(InputPatchField::PermPause),
            PropertyEdit::Select("unset".into()),
            &mut st,
            &mut proj,
        ),
        ApplyOutcome::AppliedInPlace
    );
    assert_eq!(
        apply_property_edit(
            InspectorField::ScopedInputPatchToggle(InputPatchField::PermAdvance),
            PropertyEdit::Select("unset".into()),
            &mut st,
            &mut proj,
        ),
        ApplyOutcome::AppliedInPlace
    );
    let after_clear_perms = proj.documents["startup.hks"].source.clone();
    assert!(
        after_clear_perms.contains("permissions: .{}"),
        "EmptyContainerPolicy::Preserve must keep `permissions: .{{}}`, got:\n{after_clear_perms}"
    );
    assert!(after_clear_perms.contains("// preserve policy comment"));
    assert!(after_clear_perms.contains("enabled: !isCutscene"));

    // 5. Reverting the sole top-level field on `story.withInput(.{ enabled: false }) { ... }`
    //    preserves required root `.{}` (`story.withInput(.{}) { ... }`) with 0 engine diagnostics!
    let mut root_proj = make_single_script_project(
        "story.withInput(.{ enabled: false }) {\n    \"Akari\": \"Hold on!\"\n}\n",
    );
    root_proj.selected_command = Some(0);
    let mut root_st = InspectorState {
        draft: root_proj.selected_command_item().map(|c| c.fields.clone()),
        ..default()
    };
    assert_eq!(
        apply_property_edit(
            InspectorField::ScopedInputPatchToggle(InputPatchField::Enabled),
            PropertyEdit::Select("unset".into()),
            &mut root_st,
            &mut root_proj,
        ),
        ApplyOutcome::AppliedInPlace
    );
    assert_eq!(
        root_proj.documents["startup.hks"].source,
        "story.withInput(.{}) {\n    \"Akari\": \"Hold on!\"\n}\n"
    );
    assert!(
        crate::model::snippet_tests::check_story(
            "startup.hks",
            &root_proj.documents["startup.hks"].source
        )
        .is_empty()
    );
}

#[test]
fn p0_03_live_command_inspector_sequential_play_add_property_appends_without_overwriting_driven_clip() {
    use crate::ui::universal_inspector::{
        UniversalAddPropertyButton, UniversalDrivenInput, UniversalRowChromeState,
    };
    use bevy::ui_widgets::Activate;
    use hiraku_petals::{Dropdown, DropdownSelected, FormRow};

    let initial_src = "let dynamicClip = \"wave\"\nchar(\"Hero\").play(dynamicClip)\n";
    let mut project = make_single_script_project(initial_src);
    project.selected_command = Some(1);

    let mut app = setup_inspector_test_app(project);
    app.update();

    // Initial `.play(dynamicClip)` renders its purple `UniversalDrivenInput` and exposes `+ Add Property`.
    let add_btn = {
        let w = app.world();
        assert!(
            w.iter_entities().any(|e| e.contains::<UniversalDrivenInput>()),
            "expected UniversalDrivenInput for `.play(dynamicClip)`"
        );
        w.iter_entities()
            .find(|e| e.contains::<UniversalAddPropertyButton>())
            .map(|e| e.id())
            .expect("expected mounted UniversalAddPropertyButton")
    };

    // Click `+ Add Property` and select repeatable sequential `"play"`:
    // MUST append a 2nd `.play(...)` link instead of overwriting `dynamicClip`!
    app.world_mut().trigger(Activate { entity: add_btn });
    app.world_mut().flush();
    let dropdown = *app
        .world_mut()
        .query::<&Dropdown>()
        .single(app.world())
        .expect("+ Add Property dropdown opened");
    app.world_mut().trigger(DropdownSelected {
        entity: dropdown.root,
        option_id: "play".into(),
    });
    app.update();

    let updated_src = app.world().resource::<EditorProject>().documents["startup.hks"]
        .source
        .clone();
    assert!(
        updated_src.contains("char(\"Hero\").play(dynamicClip).play("),
        "Sequential + Add Property must append a 2nd `.play(...)` and preserve `dynamicClip`, got:\n{updated_src}"
    );

    // Both occurrences (`Play Clip #1` and `Play Clip #2`) are now mounted simultaneously!
    let labels: Vec<String> = app
        .world_mut()
        .query::<(&FormRow, &UniversalRowChromeState)>()
        .iter(app.world())
        .filter_map(|(fr, _)| app.world().get::<Text>(fr.label).map(|t| t.0.clone()))
        .collect();
    assert!(
        labels.iter().any(|l| l == "Play Clip #1") && labels.iter().any(|l| l == "Play Clip #2"),
        "expected both `Play Clip #1` and `Play Clip #2` occurrence rows, got: {labels:?}"
    );
}

#[test]
fn p1_01_story_with_click_skip_mounts_block_wrapper_statement_frame_without_bool_overload() {
    use crate::model::command_list::semantic::ScopedCommand;
    use crate::ui::universal_inspector::UniversalStatementHeader;

    let src = "story.withClickSkip() {\n    delay().time(500ms).await()\n}\n";
    let mut project = make_single_script_project(src);
    project.selected_command = Some(0);

    let item = project
        .selected_command_item()
        .expect("selected story.withClickSkip");
    assert!(
        matches!(item.fields, CommandFields::ScopedBlock(ScopedCommand::ClickSkip)),
        "expected zero-arg ScopedCommand::ClickSkip, got {:?}",
        item.fields
    );
    assert!(
        crate::model::snippet_tests::check_story("startup.hks", src).is_empty(),
        "story.withClickSkip() {{ ... }} must pass engine check_story with 0 errors"
    );

    let mut app = setup_inspector_test_app(project);
    app.update();

    let hdr = app
        .world()
        .iter_entities()
        .find_map(|e| e.get::<UniversalStatementHeader>())
        .expect("expected StatementFrame BlockWrapper header for story.withClickSkip");
    assert_eq!(hdr.construct_tag, "scope{}");
}

#[test]
fn p1_02_live_command_inspector_reverts_four_channel_colorslice_composite_in_single_step() {
    use crate::ui::universal_inspector::UniversalRowChromeState;
    use bevy::ui_widgets::Activate;
    use hiraku_petals::FormRow;

    let mut project = EditorProject::load_embedded_demo();
    project.documents.insert(
        "fx.hks".to_string(),
        ScriptDocument::from_source(
            "fx.hks".to_string(),
            r#"
@:colorSlice(id: "aura", label: "Aura", start: 2, channels: 4, space: .srgb, encoding: .byte255, alpha: true)
global fn triggerStinger(
    cue: String,
    intensity: Float = 0.5,
    r: Int = 255,
    g: Int = 200,
    b: Int = 120,
    a: Int = 255,
    tag: String = "burst",
) {
}
"#
            .to_string(),
            false,
        ),
    );
    let startup_src = "@fx.triggerStinger(\"sfx/click\", 0.75, 32, 144, 240, 255, \"spark\")\n";
    let mut startup_doc =
        ScriptDocument::from_source("startup.hks".to_string(), startup_src.to_string(), false);
    startup_doc.ensure_parsed();
    project.documents.insert("startup.hks".to_string(), startup_doc);
    project.open_tabs = vec!["startup.hks".to_string(), "fx.hks".to_string()];
    project.active_tab = Some("startup.hks".to_string());
    project.selected_command = Some(0);
    project.sync_authoring_index();

    let mut app = setup_inspector_test_app(project);
    app.update();

    let aura_revert_btn = app
        .world_mut()
        .query::<(&FormRow, &UniversalRowChromeState)>()
        .iter(app.world())
        .find(|(fr, _)| {
            app.world()
                .get::<Text>(fr.label)
                .is_some_and(|t| t.0 == "Aura")
        })
        .and_then(|(_, chrome)| chrome.revert_button)
        .expect("Revert button mounted on 4-channel `Aura` composite row");

    app.world_mut().trigger(Activate {
        entity: aura_revert_btn,
    });
    app.update();

    assert_eq!(
        app.world().resource::<EditorProject>().documents["startup.hks"].source,
        "@fx.triggerStinger(\"sfx/click\", 0.75, tag: \"spark\")\n"
    );
}

#[test]
fn p1_04_live_command_inspector_color_grade_mounts_all_projections_and_edits_brightness() {
    use crate::ui::universal_inspector::UniversalRowChromeState;
    use hiraku_petals::{FormRow, PetalsScalarParts, ScalarValueChange};

    let src = "char(\"Hero\").colorGrade(255, 128, 64, 255, 0.25, 0.85)\n";
    let mut project = make_single_script_project(src);
    project.selected_command = Some(0);

    let mut app = setup_inspector_test_app(project);
    app.update();

    let (labels, brightness_scalar_root) = {
        let mut lbls = Vec::new();
        let mut bright_slot = None;
        for (fr, chrome) in app
            .world_mut()
            .query::<(&FormRow, &UniversalRowChromeState)>()
            .iter(app.world())
        {
            if let Some(txt) = app.world().get::<Text>(fr.label) {
                lbls.push(txt.0.clone());
                if txt.0 == "Color Grade · Brightness" {
                    bright_slot = Some(chrome.value_slot);
                }
            }
        }
        let slot = bright_slot.unwrap_or_else(|| {
            panic!("expected `Color Grade · Brightness` row among mounted labels: {lbls:?}")
        });
        let w = app.world();
        let mut stack = vec![slot];
        let mut scalar = None;
        while let Some(cur) = stack.pop() {
            if let Some(parts) = w.get::<PetalsScalarParts>(cur) {
                scalar = Some(parts.root);
                break;
            }
            if let Some(children) = w.get::<Children>(cur) {
                stack.extend(children.iter());
            }
        }
        (lbls, scalar.expect("PetalsScalarInput mounted inside Brightness row"))
    };

    assert!(labels.iter().any(|l| l == "Color Grade"));
    assert!(labels.iter().any(|l| l == "Color Grade · Brightness"));
    assert!(labels.iter().any(|l| l == "Color Grade · Contrast"));

    app.world_mut().trigger(ScalarValueChange {
        entity: brightness_scalar_root,
        value: 0.4,
        formatted: "0.4".into(),
        committed: true,
    });
    app.update();

    assert_eq!(
        app.world().resource::<EditorProject>().documents["startup.hks"].source,
        "char(\"Hero\").colorGrade(255, 128, 64, 255, 0.4, 0.85)\n"
    );
}

#[test]
fn p1_05_live_command_inspector_exclusive_group_replaces_show_with_hide() {
    use bevy::ui_widgets::Activate;
    use hiraku_petals::SegmentChip;

    let src = "char(\"Hero\").pose(\"neutral\").tint(255, 255, 255, 255).show()\n";
    let mut project = make_single_script_project(src);
    project.selected_command = Some(0);

    let mut app = setup_inspector_test_app(project);
    app.update();

    let hide_chip = app
        .world()
        .iter_entities()
        .find(|e| matches!(e.get::<SegmentChip>(), Some(c) if c.id == "hide"))
        .map(|e| e.id())
        .expect("expected `hide` SegmentChip mounted for `visibility` ExclusiveGroup");

    app.world_mut().trigger(Activate { entity: hide_chip });
    app.update();

    assert_eq!(
        app.world().resource::<EditorProject>().documents["startup.hks"].source,
        "char(\"Hero\").pose(\"neutral\").tint(255, 255, 255, 255).hide()\n"
    );
}

#[test]
fn p1_09_reverting_last_fluent_modifier_unmounts_universal_view_and_rebuilds_legacy_character_form() {
    use super::state::InspectorUniversalRoot;
    use crate::ui::universal_inspector::{UniversalInvocationHeader, UniversalRowChromeState};
    use bevy::ui_widgets::Activate;
    use hiraku_petals::{FormRow, PetalsColorSwatch};

    let src = "char(\"Hero\").tint(255, 128, 64, 255)\n";
    let mut project = make_single_script_project(src);
    project.selected_command = Some(0);

    let mut app = setup_inspector_test_app(project);
    app.update();

    // Before Revert: `CommandFields::FluentCall` mounts Universal Inspector (`UniversalInvocationHeader` + `PetalsColorSwatch`).
    let tint_revert_btn = {
        assert_eq!(
            app.world()
                .iter_entities()
                .filter(|e| e.contains::<UniversalInvocationHeader>())
                .count(),
            1
        );
        assert_eq!(
            app.world()
                .iter_entities()
                .filter(|e| e.contains::<PetalsColorSwatch>())
                .count(),
            1
        );
        app.world_mut()
            .query::<(&FormRow, &UniversalRowChromeState)>()
            .iter(app.world())
            .find(|(fr, _)| {
                app.world()
                    .get::<Text>(fr.label)
                    .is_some_and(|t| t.0 == "Tint")
            })
            .and_then(|(_, chrome)| chrome.revert_button)
            .expect("Revert button mounted on `Tint` modifier row")
    };

    // Click Revert on `Tint`: source simplifies to `char("Hero")\n` (`CommandFields::Character`, legacy form!).
    app.world_mut().trigger(Activate {
        entity: tint_revert_btn,
    });
    app.update();

    assert_eq!(
        app.world().resource::<EditorProject>().documents["startup.hks"].source,
        "char(\"Hero\")\n"
    );

    // Universal Inspector MUST cleanly unmount (`0` headers/swatches, `InspectorUniversalRoot` hidden)
    // AND legacy `InspectorFormRoot` MUST immediately rebuild with `Character` controls!
    let w = app.world();
    assert_eq!(
        w.iter_entities()
            .filter(|e| e.contains::<UniversalInvocationHeader>())
            .count(),
        0,
        "stale UniversalInvocationHeader must unmount when command transitions to CommandFields::Character"
    );
    let univ_root = w
        .iter_entities()
        .find(|e| e.contains::<InspectorUniversalRoot>())
        .map(|e| e.id())
        .expect("InspectorUniversalRoot entity");
    assert_eq!(w.get::<Node>(univ_root).unwrap().display, Display::None);

    let form_root = w
        .iter_entities()
        .find(|e| e.contains::<InspectorFormRoot>())
        .map(|e| e.id())
        .expect("InspectorFormRoot entity");
    assert_eq!(w.get::<Node>(form_root).unwrap().display, Display::Flex);
    let has_legacy_char_control = w
        .iter_entities()
        .filter_map(|e| e.get::<crate::ui::widgets::PropertyBinding<InspectorField>>())
        .any(|binding| matches!(binding.key, InspectorField::CharacterName));
    assert!(
        has_legacy_char_control,
        "legacy Character form rows (InspectorField::CharacterName) must rebuild immediately after universal unmount"
    );
}

#[test]
fn p0_a_repeated_fluent_operations_and_compact_character_order_are_preserved() {
    use crate::ui::universal_inspector::UniversalAddPropertyButton;
    use bevy::ui_widgets::Activate;
    use hiraku_petals::{Dropdown, DropdownSelected};

    // 1. Exact Astra P0-A counterexample: `char("Hero").hide().time(200ms).time(0s)` has repeated
    //    `.time(...)` operations -> MUST promote to `CommandFields::FluentCall` and preserve
    //    `.time(0s)` when adding `.pose(...)`!
    let repeated_src = "char(\"Hero\").hide().time(200ms).time(0s)\n";
    let mut project = make_single_script_project(repeated_src);
    project.selected_command = Some(0);
    assert!(
        matches!(
            project.selected_command_item().unwrap().fields,
            CommandFields::FluentCall { .. }
        ),
        "repeated `.time(...)` chain must promote to CommandFields::FluentCall instead of lossy compact Character"
    );

    let mut app = setup_inspector_test_app(project);
    app.update();
    let add_btn = app
        .world()
        .iter_entities()
        .find(|e| e.contains::<UniversalAddPropertyButton>())
        .map(|e| e.id())
        .expect("mounted + Add Property button");
    app.world_mut().trigger(Activate { entity: add_btn });
    app.world_mut().flush();
    let dropdown = *app
        .world_mut()
        .query::<&Dropdown>()
        .single(app.world())
        .unwrap();
    app.world_mut().trigger(DropdownSelected {
        entity: dropdown.root,
        option_id: "pose".into(),
    });
    app.update();

    let after_pose = app.world().resource::<EditorProject>().documents["startup.hks"]
        .source
        .clone();
    assert!(
        after_pose.contains(".time(200ms).time(0s)"),
        "adding `.pose(...)` MUST preserve both `.time(200ms)` and `.time(0s)`, got:\n{after_pose}"
    );
    assert!(after_pose.contains(".pose(") && after_pose.contains(".hide()"));

    // 2. Single-occurrence compact `CommandFields::Character` (`char("Hero").hide().time(200ms)`)
    //    patches in place on the AST chain, preserving existing `.hide().time(200ms)` ordering!
    let compact_src = "char(\"Hero\").hide().time(200ms)\n";
    let mut compact_proj = make_single_script_project(compact_src);
    compact_proj.selected_command = Some(0);
    let mut compact_st = InspectorState {
        draft: compact_proj.selected_command_item().map(|c| c.fields.clone()),
        ..default()
    };
    assert_eq!(
        apply_property_edit(
            InspectorField::CharacterPose,
            PropertyEdit::Text("smile".into()),
            &mut compact_st,
            &mut compact_proj,
        ),
        ApplyOutcome::AppliedInPlace
    );
    assert_eq!(
        compact_proj.documents["startup.hks"].source,
        "char(\"Hero\").pose(\"smile\").hide().time(200ms)\n"
    );
}

#[test]
fn p0_b_compact_character_and_background_escape_dollar_brace_literals() {
    // 1. Compact `CommandFields::Character` Pose edit with `${playerName}` MUST escape `${` as `\${`!
    let mut char_proj = make_single_script_project("char(\"Hero\")\n");
    char_proj.selected_command = Some(0);
    let mut char_st = InspectorState {
        draft: char_proj.selected_command_item().map(|c| c.fields.clone()),
        ..default()
    };
    assert_eq!(
        apply_property_edit(
            InspectorField::CharacterPose,
            PropertyEdit::Text("${playerName}".into()),
            &mut char_st,
            &mut char_proj,
        ),
        ApplyOutcome::AppliedInPlace
    );
    assert_eq!(
        char_proj.documents["startup.hks"].source,
        "char(\"Hero\").pose(\"\\${playerName}\")\n"
    );
    match &char_proj.selected_command_item().unwrap().fields {
        CommandFields::Character { pose, .. } => assert_eq!(pose, "${playerName}"),
        other => panic!("escaped literal pose must round-trip as compact Character, got {other:?}"),
    }

    // 2. Compact `CommandFields::Background` `patch_root_call_first_string_arg` path ALSO escapes `${`!
    let mut bg_proj = make_single_script_project("bg(\"bg/old\").transition(.fade)\n");
    bg_proj.selected_command = Some(0);
    let mut bg_st = InspectorState {
        draft: bg_proj.selected_command_item().map(|c| c.fields.clone()),
        ..default()
    };
    assert_eq!(
        apply_property_edit(
            InspectorField::BackgroundAsset,
            PropertyEdit::Text("bg/${roomId}".into()),
            &mut bg_st,
            &mut bg_proj,
        ),
        ApplyOutcome::AppliedInPlace
    );
    assert_eq!(
        bg_proj.documents["startup.hks"].source,
        "bg(\"bg/\\${roomId}\").transition(.fade)\n"
    );
}

#[test]
fn p1_d_live_command_inspector_exclusive_group_resolves_hide_then_show_as_show_and_switches_to_hide() {
    use bevy::ui_widgets::Activate;
    use hiraku_petals::SegmentChip;

    let src = "char(\"Hero\").tint(255, 255, 255, 255).hide().show()\n";
    let mut project = make_single_script_project(src);
    project.selected_command = Some(0);

    let mut app = setup_inspector_test_app(project);
    app.update();

    let hide_chip = {
        let w = app.world();
        let show_chip = w
            .iter_entities()
            .find_map(|e| e.get::<SegmentChip>().filter(|c| c.id == "show"))
            .expect("mounted `show` SegmentChip");
        assert!(
            show_chip.selected,
            "`.hide().show()` must highlight `show` (final effective peer in source order)"
        );
        w.iter_entities()
            .find(|e| matches!(e.get::<SegmentChip>(), Some(c) if c.id == "hide"))
            .map(|e| e.id())
            .expect("mounted `hide` SegmentChip")
    };

    app.world_mut().trigger(Activate { entity: hide_chip });
    app.update();

    assert_eq!(
        app.world().resource::<EditorProject>().documents["startup.hks"].source,
        "char(\"Hero\").tint(255, 255, 255, 255).hide()\n"
    );
}

#[test]
fn p1_f_delayed_await_toggle_after_selection_or_tab_switch_never_mutates_wrong_command_or_tab() {
    use crate::ui::universal_inspector::{UniversalAwaitToggle, UniversalAwaitToggled};

    let startup_src = concat!(
        "char(\"Hero\").tint(255, 128, 64, 255)\n",
        "char(\"Villain\").tint(10, 20, 30, 255)\n",
    );
    let other_src = "char(\"Bystander\").tint(1, 2, 3, 255)\n";
    let mut project = make_single_script_project(startup_src);
    let mut other_doc =
        ScriptDocument::from_source("other.hks".into(), other_src.to_string(), false);
    other_doc.ensure_parsed();
    project.documents.insert("other.hks".into(), other_doc);
    project.open_tabs.push("other.hks".into());
    project.selected_command = Some(0);

    let mut app = setup_inspector_test_app(project);
    app.update();

    // 1. Capture Command 0's live `UniversalAwaitToggle`, then switch selection to Command 1 and
    //    run `app.update()` (which advances `form_generation`). Firing the delayed event onto the
    //    live observer MUST be rejected by `validate_interaction_token`!
    let captured_v1 = app
        .world()
        .iter_entities()
        .find_map(|e| e.get::<UniversalAwaitToggle>().cloned())
        .expect("mounted UniversalAwaitToggle for Command 0");

    app.world_mut()
        .resource_mut::<EditorProject>()
        .selected_command = Some(1);
    app.update();

    let live_event_target_after_switch = app
        .world()
        .iter_entities()
        .find_map(|e| e.get::<UniversalAwaitToggle>().map(|t| t.event_target))
        .expect("live observer slot after switching to Command 1");

    app.world_mut().trigger(UniversalAwaitToggled {
        entity: live_event_target_after_switch,
        target_address: captured_v1.target_address.clone(),
        awaited: true,
        anchor: captured_v1.anchor.clone(),
        token: captured_v1.token,
    });
    app.update();

    assert_eq!(
        app.world().resource::<EditorProject>().documents["startup.hks"].source,
        startup_src,
        "stale delayed UniversalAwaitToggled after selection switch + rebuild MUST be rejected"
    );

    // 2. Select Command 0 again, capture its fresh `UniversalAwaitToggle`, then mutate BOTH
    //    `selected_command = Some(1)` AND `active_tab = Some(\"other.hks\")` BEFORE firing the
    //    event in the same frame: it MUST apply `.await()` ONLY to Command 0 in `startup.hks`
    //    (leaving `Villain` and `other.hks` untouched) and retire the token against replay!
    app.world_mut()
        .resource_mut::<EditorProject>()
        .selected_command = Some(0);
    app.update();

    let captured_v2 = app
        .world()
        .iter_entities()
        .find_map(|e| e.get::<UniversalAwaitToggle>().cloned())
        .expect("fresh UniversalAwaitToggle for Command 0");

    {
        let mut proj = app.world_mut().resource_mut::<EditorProject>();
        proj.selected_command = Some(1);
        proj.active_tab = Some("other.hks".into());
    }

    app.world_mut().trigger(UniversalAwaitToggled {
        entity: captured_v2.event_target,
        target_address: captured_v2.target_address.clone(),
        awaited: true,
        anchor: captured_v2.anchor.clone(),
        token: captured_v2.token,
    });
    // Replay the exact same event with `awaited: false`: token was retired, so replay is ignored!
    app.world_mut().trigger(UniversalAwaitToggled {
        entity: captured_v2.event_target,
        target_address: captured_v2.target_address,
        awaited: false,
        anchor: captured_v2.anchor,
        token: captured_v2.token,
    });
    app.update();

    let proj = app.world().resource::<EditorProject>();
    assert_eq!(
        proj.documents["startup.hks"].source,
        concat!(
            "char(\"Hero\").tint(255, 128, 64, 255).await()\n",
            "char(\"Villain\").tint(10, 20, 30, 255)\n",
        )
    );
    assert_eq!(proj.documents["other.hks"].source, other_src);
}

#[test]
fn p2_b_zero_arg_sequential_clear_motion_add_property_appends_repeatedly() {
    use crate::ui::universal_inspector::UniversalAddPropertyButton;
    use bevy::ui_widgets::Activate;
    use hiraku_petals::{Dropdown, DropdownSelected};

    let src = "char(\"Hero\").tint(255, 128, 64, 255).clearMotion()\n";
    let mut project = make_single_script_project(src);
    project.selected_command = Some(0);

    let mut app = setup_inspector_test_app(project);
    app.update();

    let add_btn = app
        .world()
        .iter_entities()
        .find(|e| e.contains::<UniversalAddPropertyButton>())
        .map(|e| e.id())
        .expect("mounted UniversalAddPropertyButton");
    app.world_mut().trigger(Activate { entity: add_btn });
    app.world_mut().flush();
    let dropdown = *app
        .world_mut()
        .query::<&Dropdown>()
        .single(app.world())
        .unwrap();
    app.world_mut().trigger(DropdownSelected {
        entity: dropdown.root,
        option_id: "clearMotion".into(),
    });
    app.update();

    assert_eq!(
        app.world().resource::<EditorProject>().documents["startup.hks"].source,
        "char(\"Hero\").tint(255, 128, 64, 255).clearMotion().clearMotion()\n"
    );
}

#[test]
fn p0_d_save_all_dirty_rejects_externally_created_hson_file_until_first_save() {
    use std::sync::atomic::{AtomicU64, Ordering};
    static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    let unique = format!(
        "hiraku_p0d_proj_{}_{}",
        std::process::id(),
        TMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    );
    let temp_root = std::env::temp_dir().join(unique);
    let chars_dir = temp_root.join("characters");
    std::fs::create_dir_all(&chars_dir).expect("create temp project root");

    let mut project = EditorProject::load_embedded_demo();
    project.root = temp_root.clone();
    project.workspace_root = temp_root.clone();
    project.documents.clear();
    project.hson_documents.clear();
    project.metadata_dirty = false;

    // 1. Scaffold `characters/hero.char.hson` in memory while absent on disk -> `create_only_until_saved == true`!
    project
        .sync_hson_working_copy(
            "characters/hero.char.hson",
            ".{\n    name: \"InMemoryHero\",\n}\n",
        )
        .expect("sync_hson_working_copy");
    assert!(
        project.hson_documents["characters/hero.char.hson"].create_only_until_saved,
        "brand-new unsaved HSON document must retain create_only_until_saved = true"
    );

    // 2. External process creates `characters/Hero.char.hson` (or `hero.char.hson`) before 1st Save:
    let external_path = chars_dir.join("Hero.char.hson");
    let external_contents = ".{\n    name: \"ExternalDiskHero\",\n}\n";
    std::fs::write(&external_path, external_contents).expect("write external character file");

    let err = project
        .save_all_dirty()
        .expect_err("first save_all_dirty MUST reject externally created colliding file");
    assert!(
        err.to_ascii_lowercase().contains("refusing to overwrite"),
        "unexpected error: {err}"
    );
    assert_eq!(
        std::fs::read_to_string(&external_path).unwrap(),
        external_contents,
        "externally created file MUST remain byte-for-byte untouched"
    );
    let leftover_tmps: Vec<_> = std::fs::read_dir(&chars_dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(".hiraku_tmp_"))
        .collect();
    assert!(leftover_tmps.is_empty(), "zero temp files may remain");
    assert!(project.hson_documents["characters/hero.char.hson"].dirty);
    assert!(project.hson_documents["characters/hero.char.hson"].create_only_until_saved);

    // 3. Remove external colliding file -> 1st Save succeeds and clears `create_only_until_saved`,
    //    and subsequent edits + 2nd Save atomically replace cleanly!
    std::fs::remove_file(&external_path).unwrap();
    assert_eq!(project.save_all_dirty().expect("1st clean save"), 1);
    assert!(!project.hson_documents["characters/hero.char.hson"].create_only_until_saved);
    assert_eq!(
        std::fs::read_to_string(chars_dir.join("hero.char.hson")).unwrap(),
        ".{\n    name: \"InMemoryHero\",\n}\n"
    );

    project
        .apply_hson_edit(
            "characters/hero.char.hson",
            None,
            ".{\n    name: \"UpdatedHeroV2\",\n}\n".into(),
        )
        .expect("edit after 1st save");
    assert_eq!(project.save_all_dirty().expect("2nd save replaces cleanly"), 1);
    assert_eq!(
        std::fs::read_to_string(chars_dir.join("hero.char.hson")).unwrap(),
        ".{\n    name: \"UpdatedHeroV2\",\n}\n"
    );

    let _ = std::fs::remove_dir_all(&temp_root);
}

#[test]
fn p0_01_driven_character_position_and_untouched_whitespace_or_empty_pose_are_preserved() {
    use crate::ui::universal_inspector::UniversalDrivenInput;

    // 1. Driven `.at(slot)` promotes to `CommandFields::FluentCall` so compact `.left/.center/.right`
    //    Quick Picks can NEVER overwrite `slot` without explicit ClearDriver!
    let driven_pos_src = "let slot = .left\nchar(\"Hero\").at(slot).show()\n";
    let mut driven_proj = make_single_script_project(driven_pos_src);
    driven_proj.selected_command = Some(1);
    assert!(
        matches!(
            driven_proj.selected_command_item().unwrap().fields,
            CommandFields::FluentCall { .. }
        ),
        "`char(\"Hero\").at(slot).show()` must classify as FluentCall to protect driven `slot`"
    );
    let mut app = setup_inspector_test_app(driven_proj);
    app.update();
    assert!(
        app.world()
            .iter_entities()
            .any(|e| e.contains::<UniversalDrivenInput>()),
        "driven `.at(slot)` must mount UniversalDrivenInput"
    );

    // Also guard `apply_property_edit` directly if a synthetic compact Character has non-static `slot`:
    let mut synth_proj = make_single_script_project("char(\"Hero\").show()\n");
    synth_proj.selected_command = Some(0);
    let mut synth_st = InspectorState {
        draft: Some(CommandFields::Character {
            name: "Hero".into(),
            pose: String::new(),
            slot: "customSlotVar".into(),
            visibility: "show".into(),
            duration: String::new(),
            awaited: false,
        }),
        ..default()
    };
    assert_eq!(
        apply_property_edit(
            InspectorField::CharacterPosition,
            PropertyEdit::QuickPick(".left".into()),
            &mut synth_st,
            &mut synth_proj,
        ),
        ApplyOutcome::NoOp,
        "QuickPick must refuse overwriting a non-static position expression"
    );

    // 2. Untouched `.pose(\" smile \")` preserves leading/trailing whitespace byte-for-byte when
    //    toggling visibility (`hide` -> `show`)!
    let spaced_pose_src = "char(\"Hero\").pose(\" smile \").hide()\n";
    let mut spaced_proj = make_single_script_project(spaced_pose_src);
    spaced_proj.selected_command = Some(0);
    let mut spaced_st = InspectorState {
        draft: spaced_proj.selected_command_item().map(|c| c.fields.clone()),
        ..default()
    };
    assert_eq!(
        apply_property_edit(
            InspectorField::CharacterVisibility,
            PropertyEdit::Select("show".into()),
            &mut spaced_st,
            &mut spaced_proj,
        ),
        ApplyOutcome::AppliedInPlace
    );
    assert_eq!(
        spaced_proj.documents["startup.hks"].source,
        "char(\"Hero\").pose(\" smile \").show()\n"
    );

    // 3. Explicit empty `.pose(\"\")` promotes to `CommandFields::FluentCall` so compact empty
    //    `pose` never deletes an explicit `.pose(\"\")`!
    let empty_pose_src = "char(\"Hero\").pose(\"\").hide()\n";
    let mut empty_proj = make_single_script_project(empty_pose_src);
    empty_proj.selected_command = Some(0);
    assert!(
        matches!(
            empty_proj.selected_command_item().unwrap().fields,
            CommandFields::FluentCall { .. }
        ),
        "explicit `.pose(\"\")` must promote to FluentCall rather than being conflated with absent pose"
    );
}

#[test]
fn p1_05_and_p1_06_bg_transition_dissolve_independence_same_length_add_property_anchor_and_spaced_await() {
    use crate::ui::universal_inspector::{
        UniversalAddModifierRequested, UniversalAddPropertyButton, UniversalAwaitToggle,
        UniversalAwaitToggled,
    };
    use hiraku_petals::SegmentChip;

    // 1. `P1-06`: Same-byte-length actor replacement (`"Hero"` -> `"Vill"`, identical span `0..35`)
    //    MUST reject a delayed `UniversalAddModifierRequested` carrying the pre-edit token/anchor!
    let hero_src = "char(\"Hero\").tint(255, 128, 64, 255)\n";
    let vill_src = "char(\"Vill\").tint(255, 128, 64, 255)\n";
    assert_eq!(hero_src.len(), vill_src.len());

    let mut project = make_single_script_project(hero_src);
    project.selected_command = Some(0);
    let mut app = setup_inspector_test_app(project);
    app.update();

    let captured_add = app
        .world()
        .iter_entities()
        .find_map(|e| e.get::<UniversalAddPropertyButton>().cloned())
        .expect("mounted UniversalAddPropertyButton");

    // External code-editor edit replaces `"Hero"` with `"Vill"` at the exact same byte span
    // (bumping `source_generation` `1 -> 2` BEFORE `app.update()` rebuilds!):
    assert!(
        app.world_mut()
            .resource_mut::<EditorProject>()
            .apply_hks_source_edit("startup.hks", vill_src.to_string())
    );

    app.world_mut().trigger(UniversalAddModifierRequested {
        entity: captured_add.event_target,
        target_address: captured_add.target_address,
        method_name: "pose".into(),
        token: captured_add.token,
    });
    app.update();

    assert_eq!(
        app.world().resource::<EditorProject>().documents["startup.hks"].source,
        vill_src,
        "delayed Add Property MUST be rejected by EditAnchor.source_generation when target actor changed at same byte span"
    );

    // 2. §4.3 P2: Spaced `.await( /* sync */ )` toggles off cleanly via AST span stripping!
    let spaced_await_src = "char(\"Hero\").tint(255, 128, 64, 255).await( /* sync */ )\n";
    let mut await_proj = make_single_script_project(spaced_await_src);
    await_proj.selected_command = Some(0);
    let mut await_app = setup_inspector_test_app(await_proj);
    await_app.update();

    let await_tog = await_app
        .world()
        .iter_entities()
        .find_map(|e| e.get::<UniversalAwaitToggle>().cloned())
        .expect("mounted UniversalAwaitToggle on spaced .await( )");
    await_app.world_mut().trigger(UniversalAwaitToggled {
        entity: await_tog.event_target,
        target_address: await_tog.target_address,
        awaited: false,
        anchor: await_tog.anchor,
        token: await_tog.token,
    });
    await_app.update();

    assert_eq!(
        await_app.world().resource::<EditorProject>().documents["startup.hks"].source,
        "char(\"Hero\").tint(255, 128, 64, 255)\n"
    );

    // 3. `P1-05`: `bg("room").transition(.fade).dissolve("mask", 0.25)` renders `.transition` and
    //    `.dissolve` independently without collapsing into a synthetic ExclusiveGroup chip!
    let bg_src = "bg(\"room\").transition(.fade).dissolve(\"mask\", 0.25)\n";
    let mut bg_proj = make_single_script_project(bg_src);
    bg_proj.selected_command = Some(0);
    let mut bg_app = setup_inspector_test_app(bg_proj);
    bg_app.update();
    let has_bogus_excl_dissolve_chip = bg_app
        .world()
        .iter_entities()
        .filter_map(|e| e.get::<SegmentChip>())
        .any(|c| c.id == "dissolve");
    assert!(
        !has_bogus_excl_dissolve_chip,
        "Picture `.transition` and `.dissolve` must never collapse into an ExclusiveGroup segmented chip"
    );
}
