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
            r#"import ui.widgets.*
            type Result = String
            @ui global fn main(args: .{{}}) -> UiNode {{
                canvas {{ button("newGame") {{ {content} }} }}
            }}"#
        );
        let source = r#"let action = ui.open("ui/title.ui.hks", .{})
            if action == "newGame" {
                story.goto("scripts/chapter01/entry.hks", .{ reset: .session })
            }"#;
        let program = crate::script::story::compile_story_fixture(
            "system.hks",
            source,
            &[("ui/title.ui.hks", &ui)],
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
            "ui/title.ui.hks",
            &ui,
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
            &UiFonts {
                regular: Handle::default(),
                _fonts: vec![],
            },
            &UiStyle::default(),
            &screen.children[0],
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
    let ui = r#"import ui.widgets.*
        type Result = Unit
        @ui global fn main(args: .{}) -> UiNode {
            canvas { button(1) { text("Route B") } }
        }"#;
    let source = r#"choice("Select") {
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
        "ui/choice.ui.hks",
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
        &UiFonts {
            regular: Handle::default(),
            _fonts: vec![],
        },
        &UiStyle::default(),
        &screen.children[0],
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
