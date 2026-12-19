    use super::*;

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

        // Near bottom of a 920px window -> must flip upward and stay inside viewport.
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

        // Filtering preserves original option indices so selection picks the exact method.
        assert_eq!(filter_dropdown_indices(&items, "size"), vec![2]);
        assert_eq!(filter_dropdown_indices(&items, "looped"), vec![5]);
        assert_eq!(filter_dropdown_indices(&items, "tint"), vec![3]);
        assert_eq!(filter_dropdown_indices(&items, ""), (0..items.len()).collect::<Vec<_>>());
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

        // Adding another `.pose` groups it right after the last `.pose` (index 1).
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

        // Reordering `.pose` items swaps only those two slots without disturbing `.at` / `.show`.
        assert!(swap_fluent_modifiers(&mut mods, 0, 1));
        assert_eq!(mods[0].args, vec!["\"blush\""]);
        assert_eq!(mods[1].args, vec!["\"neutral\""]);

        // Inserting a singleton inserts right before trailing `.await()`.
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

        // Exclusive group replaces `.show()` in-place with `.hide()` and clears cleanly to Default.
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
        assert!(
            !opts.iter().any(|o| o.insert_value == "scale"),
            "already-present singleton `.scale` should not be offered twice"
        );
        assert!(
            !opts.iter().any(|o| o.insert_value == "await"),
            "already-present `.await` should not be offered twice"
        );
        assert!(
            opts.iter().any(|o| o.insert_value == "pose"),
            "ordered list `.pose` must remain available to add another pose"
        );
        assert!(
            opts.iter().any(|o| o.insert_value == "at"),
            "unset singleton `.at` must remain available"
        );
    }

    #[test]
    fn condition_builder_systems_initialize_without_ecs_query_conflicts() {
        let mut world = World::new();
        IntoSystem::into_system(rebuild_inspector_on_change).initialize(&mut world);
        IntoSystem::into_system(rebuild_condition_popout_on_change).initialize(&mut world);
        IntoSystem::into_system(handle_inspector_scroll).initialize(&mut world);
        IntoSystem::into_system(handle_condition_popout_scroll).initialize(&mut world);
        IntoSystem::into_system(update_condition_drag).initialize(&mut world);
        IntoSystem::into_system(on_field_text_changed).initialize(&mut world);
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

        // Dragging [0] into middle of group [1] (y=160, outside child [1,0]) -> IntoGroup([1])
        let hit = compute_condition_drop_target(Vec2::new(100.0, 160.0), &[0], &nodes);
        assert_eq!(
            hit.map(|(k, _)| k),
            Some(ConditionDropKind::IntoGroup {
                group_path: vec![1]
            })
        );

        // Dragging [0] onto upper half of [1, 0] -> BeforeSibling([1], 0)
        let hit = compute_condition_drop_target(Vec2::new(100.0, 118.0), &[0], &nodes);
        assert_eq!(
            hit.map(|(k, _)| k),
            Some(ConditionDropKind::BeforeSibling {
                parent_path: vec![1],
                index: 0,
            })
        );

        // Dragging group [1] onto its own descendant [1, 0] must NOT target [1, 0] or [1]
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
            "UiRole presets must include `.book` (B8)"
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

        // B6: nullable required Actor.clip(String?) emits `null` instead of 0 args
        let project = EditorProject::load_embedded_demo();
        let actor = schema.builder("Actor").expect("Actor");
        let clip = actor
            .methods
            .iter()
            .find(|m| m.name == "clip")
            .expect("Actor.clip");
        assert_eq!(default_fluent_method_args(clip, &project, None), vec!["null"]);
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

        let light_args = vec!["\"sun\"".into(), "1.0".into(), "0.5".into(), "0.25".into()];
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
        assert_eq!(reparsed.permissions.as_ref().and_then(|p| p.rollback), Some(false));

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
            assert_eq!(root_args.first().map(String::as_str), Some("\"cg_overlay\""));
            assert!(modifiers.iter().any(|m| m.method == "time"));
        } else {
            panic!("expected FluentCall");
        }
    }

    #[test]
    fn action_callee_preset_chips_emit_valid_arity_and_arg_shapes() {
        let mut callee = "story.sceneTitles".to_string();
        let mut args = vec!["[\"Chapter 1\"]".to_string()];

        apply_action_callee_preset(&mut callee, &mut args, "story.input");
        assert_eq!(callee, "story.input");
        assert_eq!(args, vec![".{ enabled: false }"]);

        apply_action_callee_preset(&mut callee, &mut args, "story.sceneTitles");
        assert_eq!(callee, "story.sceneTitles");
        assert_eq!(args, vec!["[\"Chapter 1\"]"]);

        apply_action_callee_preset(&mut callee, &mut args, "story.markScene");
        assert_eq!(callee, "story.markScene");
        assert!(args.is_empty(), "story.markScene is 0-arg");

        args = vec!["\"stale\"".to_string()];
        apply_action_callee_preset(&mut callee, &mut args, "story.markOrigin");
        assert_eq!(callee, "story.markOrigin");
        assert!(args.is_empty(), "story.markOrigin is 0-arg");

        apply_action_callee_preset(&mut callee, &mut args, "printer.waitForReveal");
        assert_eq!(callee, "printer.waitForReveal");
        assert_eq!(args, vec!["8"]);

        args = vec!["0".to_string()];
        apply_action_callee_preset(&mut callee, &mut args, "printer.speed");
        assert_eq!(callee, "printer.speed");
        assert_eq!(args, vec!["1.0"]);

        args = vec!["2.0".to_string()];
        apply_action_callee_preset(&mut callee, &mut args, "printer.speed");
        assert_eq!(args, vec!["2.0"]);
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
