    use super::*;

    #[test]
    fn parses_and_edits_par_seq_await_action_and_declarations() {
        let src = r#"let .{ hero, guide } = @root.cast
let intro_anim = par {
    bg("bg/room").fade(0.5s)
    wait(0.2s)
}
ui.open(@root.ui.hud)
hero: "Welcome!"
intro_anim.await()
seq {
    wait(0.1s)
}.await()
"#;
        let (items, err) = parse_command_list(src);
        assert!(err.is_none(), "unexpected parse error: {err:?}");
        assert_eq!(items[0].kind, CommandKind::Declaration);
        assert_eq!(items[1].kind, CommandKind::Parallel);
        assert_eq!(
            items[1].fields,
            CommandFields::AsyncBlock {
                is_par: true,
                exec_mode: AsyncExecMode::Handle,
                handle_name: "intro_anim".into(),
            }
        );
        assert_eq!(items[2].indent, 1);
        assert_eq!(items[3].indent, 1);
        let ui_item = items
            .iter()
            .find(|c| matches!(&c.fields, CommandFields::ActionCall { callee, .. } if callee == "ui.open"))
            .expect("ui.open should parse as ActionCall");
        assert_eq!(ui_item.kind, CommandKind::Ui);
        let await_item = items
            .iter()
            .find(|c| matches!(&c.fields, CommandFields::AwaitTask { handle, is_cancel: false } if handle == "intro_anim"))
            .expect("intro_anim.await() should parse as AwaitTask");
        assert_eq!(await_item.kind, CommandKind::AwaitTask);
        let seq_item = items
            .iter()
            .find(|c| c.kind == CommandKind::Sequence)
            .expect("seq { ... }.await() should parse as Sequence");
        assert_eq!(
            seq_item.fields,
            CommandFields::AsyncBlock {
                is_par: false,
                exec_mode: AsyncExecMode::WaitHere,
                handle_name: String::new(),
            }
        );

        // Losslessly switch `seq { ... }.await()` to `par { ... }` (background) preserving body
        let edited_seq = apply_command_edit(
            src,
            seq_item,
            &CommandFields::AsyncBlock {
                is_par: true,
                exec_mode: AsyncExecMode::Background,
                handle_name: String::new(),
            },
        )
        .expect("should edit async block");
        assert!(edited_seq.contains("par {\n    wait(0.1s)\n}"));
        assert!(!edited_seq.contains("seq {"));

        // Losslessly switch `intro_anim.await()` to `intro_anim.cancel()`
        let edited_await = apply_command_edit(
            src,
            await_item,
            &CommandFields::AwaitTask {
                handle: "intro_anim".into(),
                is_cancel: true,
            },
        )
        .expect("should edit await task");
        assert!(edited_await.contains("intro_anim.cancel()"));
    }

    #[test]
    fn promote_to_fluent_call_upgrades_bg_char_audio_losslessly() {
        let bg = CommandFields::Background {
            asset: "bg/sky".into(),
            transition: ".fade".into(),
            duration: "500ms".into(),
            frame: String::new(),
            extra_chain: String::new(),
            awaited: true,
        };
        let promoted_bg = promote_to_fluent_call(&bg).expect("bg promotes to FluentCall");
        assert!(matches!(
            &promoted_bg,
            CommandFields::FluentCall {
                root_callee,
                builder_type,
                modifiers,
                ..
            } if root_callee == "bg"
                && builder_type == "PictureShowBuilder"
                && modifiers.len() == 3
        ));

        let ch = CommandFields::Character {
            name: "Hero".into(),
            pose: "neutral".into(),
            slot: ".center".into(),
            visibility: "show".into(),
            duration: "300ms".into(),
            awaited: false,
        };
        let promoted_ch = promote_to_fluent_call(&ch).expect("char promotes to FluentCall");
        let src = "char(\"Hero\").pose(\"neutral\").at(.center).show().time(300ms)\n";
        let (items, _) = parse_command_list(src);
        let mut with_scale = promoted_ch.clone();
        if let CommandFields::FluentCall { modifiers, .. } = &mut with_scale {
            modifiers.push(FluentModifierCall {
                method: "scale".into(),
                args: vec!["1.2".into()],
            });
        }
        let serialized = apply_command_edit(src, &items[0], &with_scale).unwrap();
        assert_eq!(
            serialized,
            "char(\"Hero\").pose(\"neutral\").at(.center).show().time(300ms).scale(1.2)\n"
        );
        let (reparsed, err) = parse_command_list(&serialized);
        assert!(err.is_none());
        assert!(matches!(reparsed[0].fields, CommandFields::FluentCall { .. }));

        let sfx = CommandFields::Audio {
            kind: "sfx".into(),
            track: "sfx/wind".into(),
            channel: "ambient".into(),
            volume: "0.7".into(),
            duration: "500ms".into(),
            looped: Some(true),
            awaited: false,
        };
        let promoted_sfx = promote_to_fluent_call(&sfx).expect("sfx promotes to FluentCall");
        assert!(matches!(
            &promoted_sfx,
            CommandFields::FluentCall {
                root_callee,
                builder_type,
                modifiers,
                ..
            } if root_callee == "sfx"
                && builder_type == "SfxBuilder"
                && modifiers.len() == 4
        ));
    }

    #[test]
    fn all_command_presets_parse_cleanly_and_have_categories() {
        for preset in NewCommandPreset::ALL {
            let (items, err) = parse_command_list(preset.snippet());
            assert!(
                err.is_none(),
                "preset {:?} snippet failed to parse: {err:?}\nsnippet:\n{}",
                preset,
                preset.snippet()
            );
            assert!(
                !items.is_empty(),
                "preset {:?} produced zero command items",
                preset
            );
            assert!(!preset.label().is_empty());
            assert!(!preset.category().label().is_empty());
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn global_var_module_import_post_process_and_ending_flow_validate_against_engine() {
        // 1. Parse & edit GlobalVariable preset cleanly
        let (g_items, g_err) = parse_command_list(NewCommandPreset::GlobalVariable.snippet());
        assert!(g_err.is_none());
        let g_item = &g_items[0];
        assert!(matches!(
            &g_item.fields,
            CommandFields::Variable {
                global: true,
                mutable: true,
                name,
                ..
            } if name == "flag"
        ));
        let edited_global = apply_command_edit(
            NewCommandPreset::GlobalVariable.snippet(),
            g_item,
            &CommandFields::Variable {
                global: true,
                mutable: true,
                name: "trust".into(),
                type_annotation: String::new(),
                expr: "0".into(),
            },
        )
        .expect("edit global var");
        assert_eq!(edited_global, "global var trust = 0");

        // 2. ModuleImport preset parses as editable Variable/Declaration (not Raw)
        let (m_items, m_err) = parse_command_list(NewCommandPreset::ModuleImport.snippet());
        assert!(m_err.is_none());
        assert!(matches!(
            &m_items[0].fields,
            CommandFields::Variable {
                global: false,
                mutable: false,
                name,
                expr,
                ..
            } if name == "route" && expr == "@root.route"
        ));

        // 3. PostProcess preset parses as structured FluentCall (not Raw)
        let (pp_items, pp_err) = parse_command_list(NewCommandPreset::PostProcess.snippet());
        assert!(pp_err.is_none());
        assert!(
            matches!(&pp_items[0].fields, CommandFields::FluentCall { root_callee, .. } if root_callee == "scene.postProcess"),
            "expected FluentCall for PostProcess, got {:?}",
            pp_items[0].fields
        );

        // 4. Validate end-to-end multi-script route state + profile unlock + post-process + reset against engine
        let tmp = std::env::temp_dir().join(format!(
            "hiraku_editor_full_arc_story_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let ws = crate::model::workspace::scaffold_new_project(&tmp, "FullArcStory", (1280, 720))
            .expect("scaffold project");
        let assets = ws.join("project");
        std::fs::create_dir_all(assets.join("scripts")).unwrap();
        std::fs::write(assets.join("route.hks"), "global var trust = 0\n").unwrap();
        std::fs::write(
            assets.join("startup.hks"),
            "let route = @root.route\nroute.trust = 0\nstory.goto(@root.scripts.act2)\n",
        )
        .unwrap();
        std::fs::write(
            assets.join("scripts/act2.hks"),
            format!(
                "let route = @root.route\n\
                 route.trust = route.trust + 1\n\
                 {}\n\
                 if route.trust >= 1 && (profile.read<Bool>(\"cleared\") ?: false) {{\n\
                     \"Narrator\": \"Unlocked path.\"\n\
                 }} else {{\n\
                     \"Narrator\": \"First run.\"\n\
                 }}\n\
                 profile.write(\"end_true\", true)\n\
                 audio.stop(.bgm).time(500ms)\n\
                 story.goto(@root.startup, .{{ reset: .session }})\n",
                NewCommandPreset::PostProcess.snippet()
            ),
        )
        .unwrap();

        hiraku_engine::validate_configured_story_project(&assets, "settings.hson", "startup.hks")
            .expect("full-arc story scripts must pass engine validation");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn parses_actor_motion_play_and_stop_motion_fluent_chains() {
        let src = r#"let hero = char("hero")
char("hero").pose("smile").motion("idle_breathe").show().time(200ms)
hero.play("wave").await()
hero.stopMotion()
"#;
        let (items, err) = parse_command_list(src);
        assert!(err.is_none(), "unexpected parse error: {err:?}");
        assert_eq!(items.len(), 4);

        assert_eq!(items[1].kind, CommandKind::Character);
        assert!(matches!(
            &items[1].fields,
            CommandFields::FluentCall { root_callee, modifiers, .. }
                if root_callee == "char"
                    && modifiers.iter().any(|m| m.method == "motion" && m.args == vec!["\"idle_breathe\""])
        ));

        assert_eq!(items[2].kind, CommandKind::Character);
        assert!(matches!(
            &items[2].fields,
            CommandFields::FluentCall { root_callee, receiver_is_var: true, modifiers, .. }
                if root_callee == "hero"
                    && modifiers.iter().any(|m| m.method == "play" && m.args == vec!["\"wave\""])
                    && modifiers.iter().any(|m| m.method == "await")
        ));

        assert_eq!(items[3].kind, CommandKind::Character);
        assert!(matches!(
            &items[3].fields,
            CommandFields::FluentCall { root_callee, receiver_is_var: true, modifiers, .. }
                if root_callee == "hero"
                    && modifiers.iter().any(|m| m.method == "stopMotion")
        ));
    }

    #[test]
    fn b1_tracks_non_actor_handles_for_stage_countdown_mounted_ui_and_movie() {
        let src = concat!(
            "let hero = char(\"hero\")\n",
            "let room = stage.open(\"stages/room\").await()\n",
            "room.camera(\"main\").time(1s)\n",
            "room.play(\"idle\").looped(true)\n",
            "room.showView(\"desk\").time(300ms)\n",
            "let t = clock.countdown().time(10s)\n",
            "t.reset().time(5s)\n",
            "t.pause()\n",
            "let hud = ui.mount(@ui.hud.view)\n",
            "hud.unmount().time(250ms)\n",
            "let m = movie(\"movies/op\")\n",
            "m.cancel()\n",
        );
        let (items, err) = parse_command_list(src);
        assert!(err.is_none(), "parse error: {err:?}");
        assert_eq!(items.len(), 12);

        // `let room = stage.open(...).await()` -> Stage FluentCall
        assert_eq!(items[1].kind, CommandKind::Stage);
        assert!(matches!(
            &items[1].fields,
            CommandFields::FluentCall { root_callee, handle_name, .. }
                if root_callee == "stage.open" && handle_name == "room"
        ));

        // `room.camera("main").time(1s)` -> typed Stage FluentCall
        assert_eq!(items[2].kind, CommandKind::Stage);
        assert!(matches!(
            &items[2].fields,
            CommandFields::FluentCall { root_callee, receiver_is_var: true, builder_type, modifiers, .. }
                if root_callee == "room" && builder_type == "Stage" && modifiers.len() == 2
        ));
        assert_eq!(items[3].kind, CommandKind::Stage);
        assert!(matches!(
            &items[3].fields,
            CommandFields::FluentCall { builder_type, .. } if builder_type == "Stage"
        ));
        assert_eq!(items[4].kind, CommandKind::Stage);
        assert!(matches!(
            &items[4].fields,
            CommandFields::FluentCall { builder_type, .. } if builder_type == "Stage"
        ));

        // `t.reset().time(5s)` & `t.pause()` -> typed Countdown FluentCall
        assert_eq!(items[5].kind, CommandKind::Wait);
        assert_eq!(items[6].kind, CommandKind::Wait);
        assert!(matches!(
            &items[6].fields,
            CommandFields::FluentCall { root_callee, receiver_is_var: true, builder_type, modifiers, .. }
                if root_callee == "t" && builder_type == "Countdown" && modifiers.len() == 2
        ));
        assert_eq!(items[7].kind, CommandKind::Wait);
        assert!(matches!(
            &items[7].fields,
            CommandFields::FluentCall { builder_type, .. } if builder_type == "Countdown"
        ));

        // `hud.unmount().time(250ms)` -> typed MountedUi FluentCall
        assert_eq!(items[8].kind, CommandKind::Ui);
        assert_eq!(items[9].kind, CommandKind::Ui);
        assert!(matches!(
            &items[9].fields,
            CommandFields::FluentCall { root_callee, receiver_is_var: true, builder_type, modifiers, .. }
                if root_callee == "hud" && builder_type == "MountedUi" && modifiers.len() == 2
        ));

        // `m.cancel()` -> typed MovieOperation FluentCall
        assert_eq!(items[10].kind, CommandKind::Movie);
        assert_eq!(items[11].kind, CommandKind::Movie);
        assert!(matches!(
            &items[11].fields,
            CommandFields::FluentCall { root_callee, receiver_is_var: true, builder_type, modifiers, .. }
                if root_callee == "m"
                    && builder_type == "MovieOperation"
                    && modifiers.len() == 1
                    && modifiers[0].method == "cancel"
        ));

        // Exposed handle tracking API for Inspector dropdowns
        assert_eq!(script_handles_for_type(src, "Actor", None), vec!["hero"]);
        assert_eq!(script_handles_for_type(src, "Stage", None), vec!["room"]);
        assert_eq!(script_handles_for_type(src, "Countdown", None), vec!["t"]);
        assert_eq!(script_handles_for_type(src, "MountedUi", None), vec!["hud"]);
        assert_eq!(script_handles_for_type(src, "MovieOperation", None), vec!["m"]);
    }

    #[test]
    fn b2_b3_b4_b6_unit_actions_printer_hide_ui_mount_noise_picture_and_nullable_args() {
        // B2: Unit-returning namespace calls route into ActionCall with proper CommandKind (never Raw!)
        let b2_src = concat!(
            "storage.save(\"slot_1\")\n",
            "storage.load(\"slot_1\")\n",
            "storage.delete(\"slot_1\")\n",
            "storage.setSuspendSlot(\"continue\")\n",
            "story.sceneTitles([\"Ch1\"])\n",
            "story.input(.{ enabled: false })\n",
            "story.markScene()\n",
            "story.markOrigin()\n",
            "playback.playGuide(\"guide_01\")\n",
        );
        let (b2_items, err) = parse_command_list(b2_src);
        assert!(err.is_none(), "parse error: {err:?}");
        assert_eq!(b2_items.len(), 9);
        for item in &b2_items {
            assert_ne!(item.kind, CommandKind::Raw, "B2 failed for {}", item.raw_source);
            assert!(
                matches!(item.fields, CommandFields::ActionCall { .. }),
                "expected ActionCall for {}, got {:?}",
                item.raw_source,
                item.fields
            );
        }
        assert_eq!(b2_items[0].kind, CommandKind::Storage);
        assert!(b2_items[0].summary.contains("Save Slot"));
        assert_eq!(b2_items[3].kind, CommandKind::Storage);
        assert!(b2_items[3].summary.contains("Suspend Slot"));
        assert_eq!(b2_items[4].kind, CommandKind::Navigate);
        assert_eq!(b2_items[5].kind, CommandKind::ControlFlow);
        assert_eq!(b2_items[6].kind, CommandKind::Navigate);
        assert_eq!(b2_items[6].summary, "Mark Scene");
        assert_eq!(b2_items[7].kind, CommandKind::Navigate);
        assert_eq!(b2_items[7].summary, "Mark Origin");
        assert_eq!(b2_items[8].kind, CommandKind::Audio);
        assert!(b2_items[8].summary.contains("Play Guide"));

        // B3: printer.hide() & ui.mount() route to FluentCall BEFORE ActionCall
        let b3_src = "printer.hide()\nprinter.hide().await()\nui.mount(@ui.hud.view)\n";
        let (b3_items, err) = parse_command_list(b3_src);
        assert!(err.is_none(), "parse error: {err:?}");
        assert_eq!(b3_items.len(), 3);
        assert!(matches!(
            &b3_items[0].fields,
            CommandFields::FluentCall { root_callee, builder_type, .. }
                if root_callee == "printer.hide" && builder_type == "PrinterHideBuilder"
        ));
        assert!(matches!(
            &b3_items[1].fields,
            CommandFields::FluentCall { root_callee, builder_type, modifiers, .. }
                if root_callee == "printer.hide"
                    && builder_type == "PrinterHideBuilder"
                    && modifiers.len() == 1
                    && modifiers[0].method == "await"
        ));
        assert!(matches!(
            &b3_items[2].fields,
            CommandFields::FluentCall { root_callee, builder_type, .. }
                if root_callee == "ui.mount" && builder_type == "UiMountBuilder"
        ));

        // B4: NoisePicture preset emits valid 4-arg FluentCall
        let (b4_items, err) = parse_command_list(NewCommandPreset::NoisePicture.snippet());
        assert!(err.is_none(), "NoisePicture parse error: {err:?}");
        assert!(matches!(
            &b4_items[0].fields,
            CommandFields::FluentCall { root_callee, root_args, .. }
                if root_callee == "scene.noisePicture" && root_args.len() == 4
        ));

        // B6: Nullable T? emits `"null"` instead of 0 args
        let schema = story_fluent_schema();
        let actor_clip = schema
            .builder("Actor")
            .unwrap()
            .methods
            .iter()
            .find(|m| m.name == "clip")
            .expect("Actor.clip");
        assert_eq!(
            default_fluent_method_args_with(actor_clip, |_| "\"x\"".into()),
            vec!["null"]
        );
        let actor_focus = schema
            .builder("Actor")
            .unwrap()
            .methods
            .iter()
            .find(|m| m.name == "focus")
            .expect("Actor.focus");
        assert_eq!(
            default_fluent_method_args_with(actor_focus, |_| "true".into()),
            vec!["null"]
        );
        let music_looped = schema
            .builder("MusicBuilder")
            .unwrap()
            .methods
            .iter()
            .find(|m| m.name == "looped")
            .expect("MusicBuilder.looped");
        assert!(
            default_fluent_method_args_with(music_looped, |_| "true".into()).is_empty(),
            "MusicBuilder.looped(Option<Bool>) should default to 0-arg .looped()"
        );
    }
