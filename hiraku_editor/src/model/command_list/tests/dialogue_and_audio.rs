    use super::*;

    #[test]
    fn parses_and_edits_audio_stop_audio_wait_assign_and_character_losslessly() {
        let src = r#"audio.stop(.bgm)
audio.stop(.named("lse1")).time(1000ms)
bgm("bgm/007/001").volume(0.8).time(500ms)
voice("voice/01").volume(0.9)
delay().unscaled().interruptible().time(2000ms).await()
g_flag = true
char("Hero").pose("neutral").show().time(300ms)
bgm("theme").looped()
sfx("rain").channel("amb").voices(4)
"#;
        let (items, err) = parse_command_list(src);
        assert!(err.is_none(), "unexpected parse error: {err:?}");
        assert_eq!(items.len(), 9);

        // 0: audio.stop(.bgm) -> switch to named channel + add fade time + await
        assert_eq!(
            items[0].fields,
            CommandFields::AudioStop {
                action: AudioStopAction::StopBgm,
                channel: String::new(),
                duration: String::new(),
                awaited: false,
            }
        );
        let edited_stop = apply_command_edit(
            src,
            &items[0],
            &CommandFields::AudioStop {
                action: AudioStopAction::StopNamed,
                channel: "se1".into(),
                duration: "500ms".into(),
                awaited: true,
            },
        )
        .unwrap();
        assert!(edited_stop.starts_with("audio.stop(.named(\"se1\")).time(500ms).await()\n"));

        // 1: audio.stop(.named("lse1")).time(1000ms) -> edit channel name cleanly
        assert_eq!(
            items[1].fields,
            CommandFields::AudioStop {
                action: AudioStopAction::StopNamed,
                channel: "lse1".into(),
                duration: "1000ms".into(),
                awaited: false,
            }
        );
        let edited_named = apply_command_edit(
            src,
            &items[1],
            &CommandFields::AudioStop {
                action: AudioStopAction::StopNamed,
                channel: "lse2".into(),
                duration: "250ms".into(),
                awaited: false,
            },
        )
        .unwrap();
        assert!(edited_named.contains("audio.stop(.named(\"lse2\")).time(250ms)\n"));

        // 2: bgm with .volume and .time
        assert_eq!(
            items[2].fields,
            CommandFields::Audio {
                kind: "bgm".into(),
                track: "bgm/007/001".into(),
                channel: String::new(),
                volume: "0.8".into(),
                duration: "500ms".into(),
                looped: None,
                awaited: false,
            }
        );

        // 3: voice with .volume (must never emit `.time(...)`)
        assert_eq!(
            items[3].fields,
            CommandFields::Audio {
                kind: "voice".into(),
                track: "voice/01".into(),
                channel: String::new(),
                volume: "0.9".into(),
                duration: String::new(),
                looped: None,
                awaited: false,
            }
        );

        // 4: delay().unscaled().interruptible().time(2000ms).await() preserves modifiers
        assert_eq!(
            items[4].fields,
            CommandFields::Wait {
                duration: "2000ms".into(),
                unscaled: true,
                interruptible: true,
                awaited: true,
            }
        );
        let edited_wait = apply_command_edit(
            src,
            &items[4],
            &CommandFields::Wait {
                duration: "1500ms".into(),
                unscaled: true,
                interruptible: true,
                awaited: true,
            },
        )
        .unwrap();
        assert!(edited_wait.contains("delay().unscaled().interruptible().time(1500ms).await()\n"));

        // 5: Assign stays assignment (NEVER turns into `var g_flag = ...`)
        assert_eq!(
            items[5].fields,
            CommandFields::Assign {
                target: "g_flag".into(),
                expr: "true".into(),
            }
        );
        let edited_assign = apply_command_edit(
            src,
            &items[5],
            &CommandFields::Assign {
                target: "g_flag".into(),
                expr: "false".into(),
            },
        )
        .unwrap();
        assert!(edited_assign.contains("\ng_flag = false\n"));
        assert!(!edited_assign.contains("var g_flag"));

        // 6: Character with .show() stays structured
        assert_eq!(
            items[6].fields,
            CommandFields::Character {
                name: "Hero".into(),
                pose: "neutral".into(),
                slot: String::new(),
                visibility: "show".into(),
                duration: "300ms".into(),
                awaited: false,
            }
        );

        // 7: Inline `.looped()` now stays structured on Tier-1 Audio!
        assert_eq!(
            items[7].fields,
            CommandFields::Audio {
                kind: "bgm".into(),
                track: "theme".into(),
                channel: String::new(),
                volume: String::new(),
                duration: String::new(),
                looped: Some(true),
                awaited: false,
            }
        );

        // 8: Advanced audio modifier (.voices(4)) routes through FluentCall cleanly
        assert!(matches!(
            &items[8].fields,
            CommandFields::FluentCall {
                root_callee,
                builder_type,
                modifiers,
                ..
            } if root_callee == "sfx"
                && builder_type == "SfxBuilder"
                && modifiers.iter().any(|m| m.method == "voices")
        ));
    }

    #[test]
    fn background_with_frame_stays_structured_and_preserves_call_order_when_swapping_asset() {
        let src = "bg(\"bg/023/002\").frame(50, 50, 1.125, 0, 1).transition(.fade).time(350ms)\n";
        let (items, err) = parse_command_list(src);
        assert!(err.is_none());
        assert_eq!(items.len(), 1);
        assert_eq!(
            items[0].fields,
            CommandFields::Background {
                asset: "bg/023/002".into(),
                transition: ".fade".into(),
                duration: "350ms".into(),
                frame: "50, 50, 1.125, 0, 1".into(),
                extra_chain: String::new(),
                awaited: false,
            }
        );

        // Swapping only the asset ID must keep frame, transition, duration, and exact order intact.
        let mut edited_fields = items[0].fields.clone();
        if let CommandFields::Background { asset, .. } = &mut edited_fields {
            *asset = "bg/023/001".into();
        }
        let edited = apply_command_edit(src, &items[0], &edited_fields).unwrap();
        assert_eq!(
            edited,
            "bg(\"bg/023/001\").frame(50, 50, 1.125, 0, 1).transition(.fade).time(350ms)\n"
        );

        // Removing frame (Fit preset) preserves transition and duration cleanly.
        if let CommandFields::Background { frame, .. } = &mut edited_fields {
            frame.clear();
        }
        let fit = apply_command_edit(src, &items[0], &edited_fields).unwrap();
        assert_eq!(fit, "bg(\"bg/023/001\").transition(.fade).time(350ms)\n");
    }

    #[test]
    fn identifier_speaker_and_fluent_chains_roundtrip_via_engine_schema() {
        let src = concat!(
            "alice: \"早上好！\"\n",
            "alice.depth(3).pose(\"Smile1\").pose(\"ArmR3\").at(.pos(502, -585)).scale(0.6).show()\n",
            "scene.curtain(1.0).time(500ms).await()\n",
            "camera(.canvas).zoom(1.08).time(1s)\n",
            "scene.hideCharacters().time(0ms)\n",
        );
        let (items, err) = parse_command_list(src);
        assert!(err.is_none(), "unexpected parse error: {err:?}");
        assert_eq!(items.len(), 5);

        assert_eq!(
            items[0].fields,
            CommandFields::Dialogue {
                mode: DialogueMode::Speak,
                speaker: "alice".into(),
                speaker_is_ident: true,
                text: "早上好！".into(),
                reading: String::new(),
                language: String::new(),
                reading_summary: String::new(),
            }
        );
        let d_edited = apply_command_edit(
            src,
            &items[0],
            &CommandFields::Dialogue {
                mode: DialogueMode::Speak,
                speaker: "bob".into(),
                speaker_is_ident: true,
                text: "早。".into(),
                reading: String::new(),
                language: String::new(),
                reading_summary: String::new(),
            },
        )
        .unwrap();
        assert!(d_edited.starts_with("bob: \"早。\"\n"));

        assert!(matches!(
            &items[1].fields,
            CommandFields::FluentCall {
                root_callee,
                receiver_is_var: true,
                builder_type,
                modifiers,
                ..
            } if root_callee == "alice" && builder_type == "Actor" && modifiers.len() == 6
        ));
        let mut actor_edited = items[1].fields.clone();
        if let CommandFields::FluentCall { modifiers, .. } = &mut actor_edited {
            modifiers[1].args[0] = "\"Flushed1\"".into();
        }
        let a_out = apply_command_edit(src, &items[1], &actor_edited).unwrap();
        assert!(a_out.contains("alice.depth(3).pose(\"Flushed1\").pose(\"ArmR3\")"));

        assert!(matches!(
            &items[2].fields,
            CommandFields::FluentCall {
                root_callee,
                receiver_is_var: false,
                modifiers,
                ..
            } if root_callee == "scene.curtain" && modifiers.len() == 2
        ));
        assert!(matches!(
            &items[3].fields,
            CommandFields::FluentCall {
                root_callee,
                receiver_is_var: false,
                modifiers,
                ..
            } if root_callee == "camera" && modifiers.len() == 2
        ));
        assert!(matches!(
            &items[4].fields,
            CommandFields::FluentCall {
                root_callee,
                receiver_is_var: false,
                modifiers,
                ..
            } if root_callee == "scene.hideCharacters" && modifiers.len() == 1
        ));
    }

    #[test]
    fn parses_picture_advanced_staging_audio_composition_and_say_line_without_raw() {
        let src = concat!(
            "scene.picture(\"overlay\", \"cg/sunset\").at(.rel(50, 50)).layer(10).tint(255, 240, 220, 200).blur(2.0).time(500ms).await()\n",
            "bg(\"bg/plaza\").blur(3.5).grayscaleGamma(0.8, 0.8, 0.8).dissolve(\"fx/wipe\", 0.2).time(600ms)\n",
            "char(\"Hero\").pose(\"smile\").scale(1.1).rotation(5.0).colorGrade(255, 240, 220, 255, 0.1, 0.05).show().time(300ms)\n",
            "sfx(\"sfx/rain\").channel(\"ambient\").looped().voices(4).volume(0.6).time(1s)\n",
            "voice(\"voice/hero_01\").channel(\"hero\").enabled(true).volume(0.9)\n",
            "scene.captureComposition().await()\n",
            "scene.revealComposition().dissolve(\"fx/wipe\", 0.25).easing(.easeOut).time(500ms).await()\n",
            "sayLine(\"Guide\", \"Step inside.\")\n",
        );
        let (items, err) = parse_command_list(src);
        assert!(err.is_none(), "unexpected parse error: {err:?}");
        assert_eq!(items.len(), 8);

        for (i, item) in items.iter().enumerate() {
            assert!(
                !matches!(item.fields, CommandFields::Raw { .. }),
                "item {i} ({}) should not fall back to Raw: {:?}",
                item.raw_source,
                item.fields
            );
        }

        // 0: scene.picture -> FluentCall on PictureShowBuilder
        assert!(matches!(
            &items[0].fields,
            CommandFields::FluentCall {
                root_callee,
                builder_type,
                root_args,
                modifiers,
                ..
            } if root_callee == "scene.picture"
                && builder_type == "PictureShowBuilder"
                && root_args.len() == 2
                && modifiers.len() == 6
        ));
        let mut pic_edited = items[0].fields.clone();
        if let CommandFields::FluentCall { root_args, .. } = &mut pic_edited {
            root_args[1] = "\"cg/dawn\"".into();
        }
        let pic_out = apply_command_edit(src, &items[0], &pic_edited).unwrap();
        assert!(pic_out.starts_with("scene.picture(\"overlay\", \"cg/dawn\").at(.rel(50, 50))"));

        // 1: advanced bg -> FluentCall (no opaque extra_chain)
        assert!(matches!(
            &items[1].fields,
            CommandFields::FluentCall {
                root_callee,
                builder_type,
                modifiers,
                ..
            } if root_callee == "bg"
                && builder_type == "PictureShowBuilder"
                && modifiers.iter().any(|m| m.method == "blur")
                && modifiers.iter().any(|m| m.method == "grayscaleGamma")
                && modifiers.iter().any(|m| m.method == "dissolve")
        ));

        // 2: advanced char -> FluentCall
        assert!(matches!(
            &items[2].fields,
            CommandFields::FluentCall {
                root_callee,
                builder_type,
                modifiers,
                ..
            } if root_callee == "char"
                && builder_type == "Actor"
                && modifiers.iter().any(|m| m.method == "colorGrade")
        ));

        // 3: advanced sfx -> FluentCall transitioning SfxBuilder -> NamedSfxBuilder
        assert!(matches!(
            &items[3].fields,
            CommandFields::FluentCall {
                root_callee,
                builder_type,
                modifiers,
                ..
            } if root_callee == "sfx"
                && builder_type == "SfxBuilder"
                && modifiers.iter().any(|m| m.method == "looped")
                && modifiers.iter().any(|m| m.method == "voices")
        ));

        // 4: advanced voice -> FluentCall
        assert!(matches!(
            &items[4].fields,
            CommandFields::FluentCall {
                root_callee,
                builder_type,
                modifiers,
                ..
            } if root_callee == "voice"
                && builder_type == "VoiceBuilder"
                && modifiers.iter().any(|m| m.method == "enabled")
        ));

        // 5 & 6: captureComposition & revealComposition -> FluentCall
        assert!(matches!(
            &items[5].fields,
            CommandFields::FluentCall { root_callee, .. } if root_callee == "scene.captureComposition"
        ));
        assert!(matches!(
            &items[6].fields,
            CommandFields::FluentCall { root_callee, modifiers, .. }
                if root_callee == "scene.revealComposition"
                    && modifiers.iter().any(|m| m.method == "dissolve")
        ));

        // 7: sayLine -> structured Dialogue Invoke
        assert_eq!(items[7].kind, CommandKind::Dialogue);
        assert!(matches!(
            &items[7].fields,
            CommandFields::Invoke(inv)
                if inv.operation.callee() == "sayLine" && inv.completion == CompletionMode::Direct
        ));
        let mut updated_say = items[7].fields.clone();
        if let CommandFields::Invoke(ref mut inv) = updated_say
            && let Operation::Catalog(ref mut cat) = inv.operation
        {
            cat.args = vec![
                CallArg::positional(ValueExpr::string("Guide")),
                CallArg::positional(ValueExpr::string("Welcome!")),
            ];
        }
        let say_out = apply_command_edit(src, &items[7], &updated_say).unwrap();
        assert!(say_out.contains("sayLine(\"Guide\", \"Welcome!\")"));
    }

    #[test]
    fn wave1_to_3_dialogue_audio_scoped_blocks_return_and_helpers_roundtrip() {
        let src = concat!(
            "let hero = char(\"Hero\")\n",
            "...: \"Continued thought.\"\n",
            "hero.pose(\"smile\").show(): \"Glad to see you!\"\n",
            "narrate(\"The rain stopped.\")\n",
            "sayWithReading(\"Hero\", \"漢字\", \"かんじ\", \"ja\", null)\n",
            "sayLineWithReading(hero, \"次\", \"つぎ\", \"ja\", \"next\")\n",
            "presentDialogueWithReading(\"Guide\", \"注\", \"ちゅう\", \"ja\", null)\n",
            "bgm(\"theme\").looped(false).volume(0.8)\n",
            "audio.stopVoice()\n",
            "audio.pauseVoice()\n",
            "audio.resumeVoice()\n",
            "ui.withRole(.dialogue, @ui.custom.view) {\n    \"Narrator\": \"Custom box.\"\n}\n",
            "fn f() {\n    return\n}\n",
        );
        let (items, err) = parse_command_list(src);
        assert!(err.is_none(), "parse error: {err:?}");

        // Continue dialogue `...: "..."`
        assert_eq!(
            items[1].fields,
            CommandFields::Dialogue {
                mode: DialogueMode::Continue,
                speaker: String::new(),
                speaker_is_ident: false,
                text: "Continued thought.".into(),
                reading: String::new(),
                language: String::new(),
                reading_summary: String::new(),
            }
        );
        assert_eq!(
            render_command_replacement(src, &items[1], &items[1].fields).as_deref(),
            Some("...: \"Continued thought.\"")
        );

        // ActorBuilder: "text"
        assert_eq!(
            items[2].fields,
            CommandFields::Dialogue {
                mode: DialogueMode::ActorSpeak,
                speaker: "hero.pose(\"smile\").show()".into(),
                speaker_is_ident: true,
                text: "Glad to see you!".into(),
                reading: String::new(),
                language: String::new(),
                reading_summary: String::new(),
            }
        );
        assert_eq!(
            render_command_replacement(src, &items[2], &items[2].fields).as_deref(),
            Some("hero.pose(\"smile\").show(): \"Glad to see you!\"")
        );

        // narrate(...)
        assert_eq!(
            items[3].fields,
            CommandFields::Dialogue {
                mode: DialogueMode::Narrate,
                speaker: String::new(),
                speaker_is_ident: false,
                text: "The rain stopped.".into(),
                reading: String::new(),
                language: String::new(),
                reading_summary: String::new(),
            }
        );
        assert_eq!(
            render_command_replacement(src, &items[3], &items[3].fields).as_deref(),
            Some("narrate(\"The rain stopped.\")")
        );

        // *WithReading round-trip
        for idx in [4, 5, 6] {
            assert_eq!(items[idx].kind, CommandKind::Dialogue);
            assert_eq!(
                render_command_replacement(src, &items[idx], &items[idx].fields).as_deref(),
                Some(items[idx].raw_source.as_str())
            );
        }

        // bgm looped(false)
        assert_eq!(
            items[7].fields,
            CommandFields::Audio {
                kind: "bgm".into(),
                track: "theme".into(),
                channel: String::new(),
                volume: "0.8".into(),
                duration: String::new(),
                looped: Some(false),
                awaited: false,
            }
        );
        assert_eq!(
            render_command_replacement(src, &items[7], &items[7].fields).as_deref(),
            Some("bgm(\"theme\").looped(false).volume(0.8)")
        );

        // Voice controls unified into AudioStop
        assert!(matches!(
            items[8].fields,
            CommandFields::AudioStop { action: AudioStopAction::StopVoice, .. }
        ));
        assert!(matches!(
            items[9].fields,
            CommandFields::AudioStop { action: AudioStopAction::PauseVoice, .. }
        ));
        assert!(matches!(
            items[10].fields,
            CommandFields::AudioStop { action: AudioStopAction::ResumeVoice, .. }
        ));
        assert_eq!(
            render_command_replacement(src, &items[8], &items[8].fields).as_deref(),
            Some("audio.stopVoice()")
        );

        // ui.withRole in ScopedBlock
        assert_eq!(items[11].kind, CommandKind::Ui);
        assert_eq!(
            items[11].fields,
            CommandFields::ScopedBlock(ScopedCommand::WithUiRole {
                role: ValueExpr::Literal(LiteralValue::EnumSymbol("dialogue".into())),
                screen: ValueExpr::ModuleRef("@ui.custom.view".into()),
            })
        );

        // `return` classified as ControlFlow
        let ret_item = items
            .iter()
            .find(|c| c.raw_source == "return")
            .expect("return item");
        assert_eq!(ret_item.kind, CommandKind::ControlFlow);

        // AudioVolumeTarget union target helpers
        assert_eq!(parse_audio_volume_target(".bgm"), Some(AudioVolumeTarget::Bgm));
        assert_eq!(
            parse_audio_volume_target(".named(\"amb\")"),
            Some(AudioVolumeTarget::Named("amb".into()))
        );
        assert_eq!(
            parse_audio_volume_target("\"amb\""),
            Some(AudioVolumeTarget::ChannelString("amb".into()))
        );
        assert_eq!(format_audio_volume_target(&AudioVolumeTarget::Bgm), ".bgm");
        assert_eq!(
            format_audio_volume_target(&AudioVolumeTarget::Named("amb".into())),
            ".named(\"amb\")"
        );
        assert_eq!(
            format_audio_volume_target(&AudioVolumeTarget::ChannelString("amb".into())),
            "\"amb\""
        );

        // InputPatchModel helpers
        let patch_src = ".{ enabled: false, fastForward: false, permissions: .{ pause: false, history: false } }";
        let parsed_patch = parse_input_patch_expr(patch_src).expect("parse InputPatch");
        assert_eq!(parsed_patch.enabled, Some(false));
        assert_eq!(parsed_patch.fast_forward, Some(false));
        assert_eq!(
            parsed_patch.permissions.as_ref().and_then(|p| p.pause),
            Some(false)
        );
        assert_eq!(format_input_patch_expr(&parsed_patch), patch_src);
    }
