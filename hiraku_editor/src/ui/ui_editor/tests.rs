use super::actions::{ON_CHANGE_PRESETS, ParsedUiClickAction, parse_ui_click_action};
use super::rebuild::rebuild_ui_editor_views;
use bevy::prelude::{IntoSystem, System, World};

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
        // Verify structured parsing roundtrips for new action kinds
        assert_eq!(
            parse_ui_click_action("close(\"extra\")"),
            ParsedUiClickAction::Close("\"extra\"".into())
        );
        assert_eq!(
            parse_ui_click_action("audio.playBgm(\"bgm/theme\"); ()"),
            ParsedUiClickAction::PlayBgm("bgm/theme".into())
        );
        assert_eq!(
            parse_ui_click_action("audio.stopBgm(); ()"),
            ParsedUiClickAction::StopBgm
        );
        assert_eq!(
            parse_ui_click_action("viewing = \"cg/end_1\""),
            ParsedUiClickAction::SetState {
                var: "viewing".into(),
                value: "\"cg/end_1\"".into()
            }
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

        // Custom ui/extra.hks exercising global var viewing, profile.read<Bool>, .visible, .enabled,
        // Set State, Play BGM, Stop BGM, Save, Load, Auto, Skip, Hide UI, Voice, Exit, Close!
        let extra_hks = r#"global var viewing: String = ""

global fn view(close: Fn() -> Unit) -> UiNode {
    canvas {
        column {
            button { text("CG 1") }.size(.abs(200, 60)).visible(profile.read<Bool>("cg_01") ?: false).enabled(profile.read<Bool>("cg_01") ?: false).onClick { viewing = "bg/default" }
            button { text("Close CG") }.size(.abs(200, 60)).visible(viewing != "").onClick { viewing = "" }
            button { text("Play BGM") }.size(.abs(200, 60)).onClick { audio.playBgm("theme"); () }
            button { text("Stop BGM") }.size(.abs(200, 60)).onClick { audio.stopBgm(); () }
            button { text("Save") }.size(.abs(200, 60)).onClick { storage.save("slot_1"); () }
            button { text("Load") }.size(.abs(200, 60)).onClick { storage.load("slot_1"); () }
            button { text("Auto") }.size(.abs(200, 60)).onClick { preferences.setAutoDialogue(!dialogue.autoEnabled); () }
            button { text("Skip") }.size(.abs(200, 60)).onClick { preferences.setFastForward(!dialogue.fastForwardEnabled); () }
            button { text("Hide") }.size(.abs(200, 60)).onClick { story.hideInterface(); () }
            button { text("Voice") }.size(.abs(200, 60)).onClick { audio.playVoice(dialogue.voice); () }
            button { text("Exit") }.size(.abs(200, 60)).onClick { exit(); () }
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
            .expect("custom Extra gallery + Title wiring + all onClick presets must pass engine validation");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn ui_editor_systems_have_no_query_conflicts() {
        let mut world = World::new();
        let mut sys = IntoSystem::into_system(rebuild_ui_editor_views);
        sys.initialize(&mut world);
    }
