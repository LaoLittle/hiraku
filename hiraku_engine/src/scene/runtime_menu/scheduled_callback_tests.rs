use super::*;
use crate::scene::{drive_story_runtime, poll_story_completions};
use crate::script::story::StoryRuntimeEvent;
use crate::{scene::UiFonts, ui::ScreenSpec};
use bevy::ecs::world::CommandQueue;
use std::time::{Duration, Instant};

fn isolated(name: &str) -> bool {
    const CHILD: &str = "HIRAKU_SCHEDULED_CALLBACK_CHILD";
    let name = format!("{}::{name}", module_path!().split_once("::").unwrap().1);
    if std::env::var(CHILD).ok().as_deref() == Some(name.as_str()) {
        return true;
    }
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &name, "--nocapture", "--test-threads=1"])
        .env(CHILD, &name)
        .status()
        .unwrap();
    assert!(status.success(), "isolated scheduled callback process failed");
    false
}

/// A trial cut-in is opened inside `story.withInput(.{ enabled: false })` and
/// closes itself from an `.after` timer. Disabled input must not discard that
/// timer, or the story waits on the modal forever.
#[test]
fn elapsed_timer_closes_a_waiting_modal_while_story_input_is_disabled() {
    if !isolated("elapsed_timer_closes_a_waiting_modal_while_story_input_is_disabled") {
        return;
    }
    hiraku_storage::initialize_runtime("scheduled-callback-fixture", vec![]);
    let ui = r#"import ui.widgets.*
        type Result = Unit
        @ui global fn main(args: .{}) -> UiNode {
            canvas { text("cut-in") }.overlay(0, 0, 0, 0).after { ui.close(()) }.time(1ms)
        }"#;
    let program = crate::script::story::compile_story_fixture(
        "trial.hks",
        "global var resumed = false\nui.open(\"ui/cutin.ui.hks\", .{})\nresumed = true",
        &[("ui/cutin.ui.hks", ui)],
    )
    .unwrap();
    let mut story = StoryRuntime::new(program).unwrap();
    assert!(matches!(story.step().unwrap(), Some(StoryRuntimeEvent::OpenUi { .. })));
    let mut runtime = ScriptRuntimeState::default();
    runtime.start_story(story);
    runtime.current_script = Some("trial.hks".into());
    let request = runtime.register_boundary_request().unwrap();
    let screen: ScreenSpec = crate::script::ui::evaluate_ui_component_named_with_args(
        "ui/cutin.ui.hks",
        ui,
        crate::script::ui::UiContext::default(),
        &TextureCatalog::default(),
        &TermCatalog::default(),
        &[StoredValue::Map(BTreeMap::new())],
    )
    .unwrap();

    let mut app = App::new();
    app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
        // The UI clock only advances a screen once its image/shader dependencies exist.
        .init_asset::<Image>()
        .init_asset::<bevy::shader::Shader>()
        .insert_resource(runtime)
        .init_resource::<crate::scene::save_preview::SavePreview>()
        .init_resource::<crate::dependencies::ScriptDependencies>()
        .init_resource::<TextureCatalog>()
        .init_resource::<TermCatalog>()
        .init_resource::<SceneSharedState>()
        .init_resource::<FrontendState>()
        .init_resource::<UserSettings>()
        .init_resource::<crate::ui::UiModels>()
        .init_resource::<UiStyle>()
        .init_resource::<DialogueHistoryState>()
        .init_resource::<StageState>()
        .init_resource::<PendingWaits>()
        .init_resource::<PendingScriptCommands>()
        .init_resource::<DialogueState>()
        .init_resource::<SceneChoiceState>()
        .init_resource::<ScreenUiState>()
        .init_resource::<OverlayUiState>()
        .init_resource::<AnimationState>()
        .init_resource::<VoiceState>()
        .init_resource::<PendingCharacterShows>()
        .insert_resource(VfsResource(crate::vfs::HdpVfs::new("unused-scheduled-fixture").into()))
        .add_message::<crate::scene::screen_ui::UiEffectMessage>()
        .add_message::<ScriptResponseMessage>()
        .add_message::<PointerClick>()
        .add_message::<crate::scene::widgets::UiCallbackRequest>()
        .add_message::<bevy::window::RequestRedraw>()
        .add_systems(
            Update,
            (
                crate::scene::ui_timers::tick,
                handle_runtime_menu_buttons,
                poll_story_completions,
                drive_story_runtime,
            )
                .chain(),
        );
    let assets = app.world().resource::<AssetServer>().clone();
    let mut queue = CommandQueue::default();
    let root = {
        let mut commands = Commands::new(&mut queue, app.world());
        crate::scene::screen_ui::spawn_screen_ui(
            &mut commands,
            &assets,
            &UiFonts { regular: Handle::default(), _fonts: vec![] },
            &UiStyle::default(),
            &screen,
            true,
        )
        .root
    };
    queue.apply(app.world_mut());
    {
        let mut state = app.world_mut().resource_mut::<ScreenUiState>();
        state.active_root = Some(root);
        state.waiting = Some(request);
    }
    app.world_mut().resource_mut::<SceneSharedState>().0.input_mode.enabled = false;

    let resumed = |world: &World| {
        world.resource::<ScriptRuntimeState>().story().is_some_and(|story| {
            story.export_global("resumed").ok().flatten() == Some(hiraku_script::Value::Bool(true))
        })
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while !resumed(app.world()) {
        assert!(Instant::now() < deadline, "the cut-in timer never released its story");
        std::thread::sleep(Duration::from_millis(2));
        app.update();
    }
    let runtime = app.world().resource::<ScriptRuntimeState>();
    assert_eq!(runtime.failure(), None);
    assert_ne!(runtime.pending_request(), Some(request));
    assert_eq!(app.world().resource::<ScreenUiState>().active_root, None);
    // Disabled input still consumes player clicks; only the schedule ran.
    assert!(!app.world().resource::<SceneSharedState>().0.input_mode.enabled);
}
