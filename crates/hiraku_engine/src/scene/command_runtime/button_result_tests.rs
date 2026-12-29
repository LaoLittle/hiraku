use super::*;
use crate::glossary::TermCatalog;
use crate::scene::screen_ui::{
    handle_screen_buttons, handle_screen_image_buttons, spawn_screen_node_entity,
};
use crate::script::story::StoryRuntimeEvent;
use bevy::{
    camera::NormalizedRenderTarget,
    picking::{
        backend::HitData,
        pointer::{Location, PointerId},
    },
};

#[test]
fn text_and_image_value_buttons_resume_typed_ui_and_navigate_once() {
    for content in ["text(\"New Game\")", "image(\"save-thumbnail://new-game\")"] {
        let ui = format!(
            r#"            @:context(modal: Modal<Unit, String>)
            global fn main() -> UiNode {{
                box {{ button("newGame") {{ {content} }} }}.onBack {{ modal.closer.close("") }}
            }}"#
        );
        let source = r#"let action = ui.open(@ui.title.main, ())
            if action == "newGame" {
                story.goto(@scripts.chapter01.entry, .{ reset: .session })
            }"#;
        let program = crate::script::story::compile_story_fixture(
            "system.hks",
            source,
            &[("ui/title.hks", &ui), ("scripts/chapter01/entry.hks", "")],
        )
        .unwrap();
        let mut story = StoryRuntime::new(program).unwrap();
        let event = story.step().unwrap().unwrap();
        assert!(matches!(&event, StoryRuntimeEvent::OpenUi { .. }));
        let mut runtime = ScriptRuntimeState::default();
        runtime.start_story(story);
        runtime.current_script = Some("system.hks".into());
        let mut journal = crate::script::replay::ReplayJournal::recording("system.hks".into());
        journal.destination =
            crate::script::replay::boundary("system.hks", &mut runtime.replay_dialogue, &event)
                .unwrap();
        runtime.replay = Some(journal);
        let request = runtime.register_boundary_request().unwrap();
        let screen = crate::script::ui::evaluate_ui_component_named_with_args(
            "ui/title.hks",
            &ui,
            crate::script::ui::UiContext::default(),
            &TextureCatalog::default(),
            &TermCatalog::default(),
            &[],
        )
        .unwrap();
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .insert_resource(runtime)
            .init_resource::<ScreenUiState>()
            .init_resource::<crate::dependencies::ScriptDependencies>()
            .init_resource::<PendingScriptCommands>()
            .init_resource::<UserSettings>()
            .init_resource::<crate::ui::UiModels>()
            .init_resource::<DialogueHistoryState>()
            .init_resource::<SceneSharedState>()
            .insert_resource(VfsResource(std::sync::Arc::new(crate::vfs::HdpVfs::new(
                "unused-button-fixture",
            ))))
            .add_message::<PointerClick>()
            .add_message::<ScriptResponseMessage>()
            .add_systems(
                Update,
                (
                    handle_screen_buttons,
                    handle_screen_image_buttons,
                    poll_story_completions,
                    drive_story_runtime,
                )
                    .chain(),
            );
        let root = app.world_mut().spawn_empty().id();
        let server = app.world().resource::<AssetServer>().clone();
        let button = spawn_screen_node_entity(
            &mut app.world_mut().commands(),
            root,
            &server,
            None,
            &UiFonts {
                regular: Handle::default(),
                _fonts: vec![],
            },
            &UiStyle::default(),
            &screen.root_children()[0],
            &mut vec![],
        );
        app.world_mut().flush();
        {
            let mut state = app.world_mut().resource_mut::<ScreenUiState>();
            state.active_root = Some(root);
            state.waiting = Some(request);
        }
        let click = || PointerClick {
            entity: button,
            pointer: Pointer::new(
                PointerId::Mouse,
                Location {
                    target: NormalizedRenderTarget::None {
                        width: 1,
                        height: 1,
                    },
                    position: Vec2::ZERO,
                },
            ),
            button: PointerButton::Primary,
            hit: HitData {
                camera: root,
                depth: 0.0,
                position: None,
                normal: None,
                extra: None,
            },
            duration: std::time::Duration::ZERO,
            count: 1,
        };
        app.world_mut().write_message(click());
        app.update();
        let runtime = app.world().resource::<ScriptRuntimeState>();
        assert!(!runtime.is_failed(), "{:?}", runtime.failure());
        assert_ne!(runtime.pending_request(), Some(request));
        let navigation_count = |world: &World| {
            world.resource::<PendingScriptCommands>().items.iter()
            .filter(|queued| matches!(&queued.command,
                QueuedSceneCommand::Script(ScriptCommand::Runtime(RuntimeCommand::Navigate { request, .. }))
                    if request.path == "scripts/chapter01/entry.hks" && request.reset == NavigationReset::Session))
            .count()
        };
        assert_eq!(
            navigation_count(app.world()),
            1,
            "{content}: click must reach Story navigation"
        );
        assert!(
            runtime
                .replay
                .as_ref()
                .unwrap()
                .events
                .iter()
                .any(|event| matches!(
                    event,
                    crate::script::replay::ReplayEvent::Input {
                        kind: crate::script::replay::InputKind::UiResult,
                        ..
                    }
                ))
        );
        app.world_mut().write_message(click());
        app.update();
        assert_eq!(
            navigation_count(app.world()),
            1,
            "duplicate click must not repeat navigation"
        );
    }
}

#[test]
fn choice_option_button_resumes_the_selected_branch() {
    let ui = r#"        global fn main() -> UiNode {
            box { button(1) { text("Route B") } }
        }"#;
    let source = r#"choice {
            prompt("Select")
            option("Route A") { log("selected A") }
            option("Route B") { log("selected B") }
        }"#;
    let program = crate::script::story::compile_story_bytecode("choice.hks", source).unwrap();
    let mut story = StoryRuntime::new(program).unwrap();
    let event = story.step().unwrap().unwrap();
    assert!(matches!(&event, StoryRuntimeEvent::Choice { .. }));
    let mut runtime = ScriptRuntimeState::default();
    runtime.start_story(story);
    runtime.current_script = Some("choice.hks".into());
    let request = runtime.register_boundary_request().unwrap();
    let screen = crate::script::ui::evaluate_ui_component_named_with_args(
        "ui/choice.hks",
        ui,
        crate::script::ui::UiContext::default(),
        &TextureCatalog::default(),
        &TermCatalog::default(),
        &[StoredValue::Map(BTreeMap::new())],
    )
    .unwrap();
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
        .init_asset::<Image>()
        .insert_resource(runtime)
        .init_resource::<ScreenUiState>()
        .init_resource::<crate::dependencies::ScriptDependencies>()
        .init_resource::<PendingScriptCommands>()
        .init_resource::<UserSettings>()
        .init_resource::<crate::ui::UiModels>()
        .init_resource::<DialogueHistoryState>()
        .init_resource::<SceneSharedState>()
        .insert_resource(VfsResource(std::sync::Arc::new(crate::vfs::HdpVfs::new(
            "unused-choice-fixture",
        ))))
        .add_message::<PointerClick>()
        .add_message::<ScriptResponseMessage>()
        .add_systems(
            Update,
            (handle_screen_buttons, poll_story_completions, drive_story_runtime).chain(),
        );
    let root = app.world_mut().spawn_empty().id();
    let server = app.world().resource::<AssetServer>().clone();
    let button = spawn_screen_node_entity(
        &mut app.world_mut().commands(),
        root,
        &server,
        None,
        &UiFonts {
            regular: Handle::default(),
            _fonts: vec![],
        },
        &UiStyle::default(),
        &screen.root_children()[0],
        &mut vec![],
    );
    app.world_mut().flush();
    {
        let mut state = app.world_mut().resource_mut::<ScreenUiState>();
        state.active_root = Some(root);
        state.waiting = Some(request);
    }
    app.world_mut().write_message(PointerClick {
        entity: button,
        pointer: Pointer::new(
            PointerId::Mouse,
            Location {
                target: NormalizedRenderTarget::None {
                    width: 1,
                    height: 1,
                },
                position: Vec2::ZERO,
            },
        ),
        button: PointerButton::Primary,
        hit: HitData {
            camera: root,
            depth: 0.0,
            position: None,
            normal: None,
            extra: None,
        },
        duration: std::time::Duration::ZERO,
        count: 1,
    });
    app.update();
    let runtime = app.world().resource::<ScriptRuntimeState>();
    assert!(!runtime.is_failed(), "{:?}", runtime.failure());
    assert_ne!(runtime.pending_request(), Some(request), "the choice must leave its boundary");
    let logs = app
        .world()
        .resource::<PendingScriptCommands>()
        .items
        .iter()
        .filter_map(|queued| match &queued.command {
            QueuedSceneCommand::Script(ScriptCommand::Runtime(RuntimeCommand::Log(text))) => {
                Some(text.as_str())
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(logs, ["selected B"]);
}

#[test]
fn p0_2_rejected_modal_value_button_preserves_waiting_and_allows_subsequent_valid_click() {
    let ui = r#"
        @:context(modal: Modal<Unit, String>)
        global fn main() -> UiNode {
            row {
                button(1) { text("Wrong Int") }
                button("ok") { text("Valid String") }
            }
        }
    "#;
    let source = r#"
        let reply = ui.open(@ui.confirm.main, ())
        log(reply)
    "#;
    let program = crate::script::story::compile_story_fixture(
        "system.hks",
        source,
        &[("ui/confirm.hks", ui)],
    )
    .unwrap();
    let mut story = StoryRuntime::new(program).unwrap();
    let event = story.step().unwrap().unwrap();
    assert!(matches!(&event, StoryRuntimeEvent::OpenUi { .. }));
    let mut runtime = ScriptRuntimeState::default();
    runtime.start_story(story);
    runtime.current_script = Some("system.hks".into());
    let request = runtime.register_boundary_request().unwrap();
    let screen = crate::script::ui::evaluate_ui_component_named_with_args(
        "ui/confirm.hks",
        ui,
        crate::script::ui::UiContext::default(),
        &TextureCatalog::default(),
        &TermCatalog::default(),
        &[],
    )
    .unwrap();

    let mut app = App::new();
    app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
        .init_asset::<Image>()
        .insert_resource(runtime)
        .init_resource::<ScreenUiState>()
        .init_resource::<crate::dependencies::ScriptDependencies>()
        .init_resource::<PendingScriptCommands>()
        .init_resource::<UserSettings>()
        .init_resource::<crate::ui::UiModels>()
        .init_resource::<DialogueHistoryState>()
        .init_resource::<SceneSharedState>()
        .insert_resource(VfsResource(std::sync::Arc::new(crate::vfs::HdpVfs::new(
            "unused-p0-2-modal-fixture",
        ))))
        .add_message::<PointerClick>()
        .add_message::<ScriptResponseMessage>()
        .add_systems(
            Update,
            (handle_screen_buttons, poll_story_completions, drive_story_runtime).chain(),
        );
    let root = app.world_mut().spawn_empty().id();
    let server = app.world().resource::<AssetServer>().clone();
    let row_children = screen.root_children();
    assert_eq!(row_children.len(), 2);
    let wrong_btn = spawn_screen_node_entity(
        &mut app.world_mut().commands(),
        root,
        &server,
        None,
        &UiFonts {
            regular: Handle::default(),
            _fonts: vec![],
        },
        &UiStyle::default(),
        &row_children[0],
        &mut vec![],
    );
    let valid_btn = spawn_screen_node_entity(
        &mut app.world_mut().commands(),
        root,
        &server,
        None,
        &UiFonts {
            regular: Handle::default(),
            _fonts: vec![],
        },
        &UiStyle::default(),
        &row_children[1],
        &mut vec![],
    );
    app.world_mut().flush();
    {
        let mut state = app.world_mut().resource_mut::<ScreenUiState>();
        state.active_root = Some(root);
        state.waiting = Some(request);
    }

    let make_click = |entity: Entity| PointerClick {
        entity,
        pointer: Pointer::new(
            PointerId::Mouse,
            Location {
                target: NormalizedRenderTarget::None {
                    width: 1,
                    height: 1,
                },
                position: Vec2::ZERO,
            },
        ),
        button: PointerButton::Primary,
        hit: HitData {
            camera: root,
            depth: 0.0,
            position: None,
            normal: None,
            extra: None,
        },
        duration: std::time::Duration::ZERO,
        count: 1,
    };

    // 1. Click integer-valued button on a String modal -> MUST be rejected without clearing screen.waiting.
    app.world_mut().write_message(make_click(wrong_btn));
    app.update();
    assert_eq!(
        app.world().resource::<ScreenUiState>().waiting,
        Some(request),
        "rejected button click must NOT clear screen.waiting"
    );
    assert_eq!(
        app.world().resource::<ScriptRuntimeState>().pending_request(),
        Some(request),
        "story must remain waiting on the same request after rejection"
    );

    // 2. Subsequent valid String button click MUST succeed and resume the story!
    app.world_mut().write_message(make_click(valid_btn));
    app.update();
    let runtime = app.world().resource::<ScriptRuntimeState>();
    assert!(!runtime.is_failed(), "{:?}", runtime.failure());
    assert_ne!(runtime.pending_request(), Some(request));
    assert_eq!(app.world().resource::<ScreenUiState>().waiting, None);
    let logs = app
        .world()
        .resource::<PendingScriptCommands>()
        .items
        .iter()
        .filter_map(|queued| match &queued.command {
            QueuedSceneCommand::Script(ScriptCommand::Runtime(RuntimeCommand::Log(text))) => {
                Some(text.as_str())
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(logs, ["ok"]);
}

#[test]
fn p0_2_rejected_out_of_range_choice_button_preserves_waiting_and_allows_valid_choice() {
    let ui = r#"
        global fn main() -> UiNode {
            row {
                button(99) { text("Out of range") }
                button(1) { text("Route B") }
            }
        }
    "#;
    let source = r#"
        choice {
            prompt("Select")
            option("Route A") { log("selected A") }
            option("Route B") { log("selected B") }
        }
    "#;
    let program = crate::script::story::compile_story_bytecode("choice.hks", source).unwrap();
    let mut story = StoryRuntime::new(program).unwrap();
    let event = story.step().unwrap().unwrap();
    assert!(matches!(&event, StoryRuntimeEvent::Choice { .. }));
    let mut runtime = ScriptRuntimeState::default();
    runtime.start_story(story);
    runtime.current_script = Some("choice.hks".into());
    let request = runtime.register_boundary_request().unwrap();
    let screen = crate::script::ui::evaluate_ui_component_named_with_args(
        "ui/choice.hks",
        ui,
        crate::script::ui::UiContext::default(),
        &TextureCatalog::default(),
        &TermCatalog::default(),
        &[StoredValue::Map(BTreeMap::new())],
    )
    .unwrap();

    let mut app = App::new();
    app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
        .init_asset::<Image>()
        .insert_resource(runtime)
        .init_resource::<ScreenUiState>()
        .init_resource::<crate::dependencies::ScriptDependencies>()
        .init_resource::<PendingScriptCommands>()
        .init_resource::<UserSettings>()
        .init_resource::<crate::ui::UiModels>()
        .init_resource::<DialogueHistoryState>()
        .init_resource::<SceneSharedState>()
        .insert_resource(VfsResource(std::sync::Arc::new(crate::vfs::HdpVfs::new(
            "unused-p0-2-choice-fixture",
        ))))
        .add_message::<PointerClick>()
        .add_message::<ScriptResponseMessage>()
        .add_systems(
            Update,
            (handle_screen_buttons, poll_story_completions, drive_story_runtime).chain(),
        );
    let root = app.world_mut().spawn_empty().id();
    let server = app.world().resource::<AssetServer>().clone();
    let row_children = screen.root_children();
    let bad_btn = spawn_screen_node_entity(
        &mut app.world_mut().commands(),
        root,
        &server,
        None,
        &UiFonts {
            regular: Handle::default(),
            _fonts: vec![],
        },
        &UiStyle::default(),
        &row_children[0],
        &mut vec![],
    );
    let good_btn = spawn_screen_node_entity(
        &mut app.world_mut().commands(),
        root,
        &server,
        None,
        &UiFonts {
            regular: Handle::default(),
            _fonts: vec![],
        },
        &UiStyle::default(),
        &row_children[1],
        &mut vec![],
    );
    app.world_mut().flush();
    {
        let mut state = app.world_mut().resource_mut::<ScreenUiState>();
        state.active_root = Some(root);
        state.waiting = Some(request);
    }

    let make_click = |entity: Entity| PointerClick {
        entity,
        pointer: Pointer::new(
            PointerId::Mouse,
            Location {
                target: NormalizedRenderTarget::None {
                    width: 1,
                    height: 1,
                },
                position: Vec2::ZERO,
            },
        ),
        button: PointerButton::Primary,
        hit: HitData {
            camera: root,
            depth: 0.0,
            position: None,
            normal: None,
            extra: None,
        },
        duration: std::time::Duration::ZERO,
        count: 1,
    };

    // 1. Out-of-range index 99 is rejected without clearing screen.waiting.
    app.world_mut().write_message(make_click(bad_btn));
    app.update();
    assert_eq!(app.world().resource::<ScreenUiState>().waiting, Some(request));
    assert_eq!(
        app.world().resource::<ScriptRuntimeState>().pending_request(),
        Some(request)
    );

    // 2. Valid index 1 then resumes Route B cleanly.
    app.world_mut().write_message(make_click(good_btn));
    app.update();
    let runtime = app.world().resource::<ScriptRuntimeState>();
    assert!(!runtime.is_failed(), "{:?}", runtime.failure());
    assert_ne!(runtime.pending_request(), Some(request));
    let logs = app
        .world()
        .resource::<PendingScriptCommands>()
        .items
        .iter()
        .filter_map(|queued| match &queued.command {
            QueuedSceneCommand::Script(ScriptCommand::Runtime(RuntimeCommand::Log(text))) => {
                Some(text.as_str())
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(logs, ["selected B"]);
}
